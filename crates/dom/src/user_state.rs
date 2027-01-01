//! Состояния пользователя `:hover`, `:active`, `:focus`, `:focus-visible`, `:focus-within`
//! (Blink `UserActionElementSet`, `SelectorChecker::MatchesFocusVisiblePseudoClass`,
//! selector_checker.cc:3828). `:hover` и `:active` — отметки элементов ([`UserTargets`]), которые
//! ставит проверка попадания события мыши ([`hit_tested`]) и кадр ([`begin_frame`]), а снимает
//! удаление из дерева ([`removed`]); фокус — `focused` документа и [`UserInput`] окна.

use crate::node::{self, Node};
use crate::pointer::{MouseAction, MouseInput};
use untra_js::{GcCell, Member, MemberVec, Trace, event_loop};
use crate::window::Window;
use untra_js::{Gc, Scope};
use untra_style::UserState;

/// Чем поставлен фокус (Blink `FocusType`: `kMouse`, `kForward`/`kBackward`, `kScript`/`kNone`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusType {
    Mouse,
    Keyboard,
    Script,
}

/// Состояние ввода документа окна.
#[derive(Clone, Copy, Default)]
pub(crate) struct UserInput {
    /// Blink `MouseEventManager::mouse_pressed_`.
    pressed: bool,
    /// Blink `last_known_mouse_position_`: точка окна; `None` — неизвестна.
    point: Option<(f64, f64)>,
    /// Раскладок на потоке к последней проверке `:hover` в кадре: их стало больше — Blink
    /// `hover_state_dirty_` (ставит `LocalFrameView::PerformPostLayoutTasks`,
    /// local_frame_view.cc:2014-2018).
    layouts: u64,
    /// Blink `hover_state_dirty_` от конца прокрутки (`ScrollableArea::OnScrollFinished`,
    /// scrollable_area.cc:1206-1211).
    scrolled: bool,
    /// Элемент под указателем снят (Blink `ScheduleHoverStateUpdate`).
    dirty: bool,
    /// Blink `Document::LastFocusType() == kMouse` (фокус из скрипта его не меняет).
    last_mouse: bool,
    /// Blink `Document::HadKeyboardEvent`.
    keyboard: bool,
}

/// Элементы `:hover` и `:active` документа окна.
#[derive(Trace)]
pub(crate) struct UserTargets {
    /// Blink `Document::hover_element_` и `active_element_`: концы цепочек.
    hover: Member<Node>,
    active: Member<Node>,
    /// Элементы с отметкой `kHoveredFlag` и `kActiveFlag`.
    hovered: MemberVec<Node>,
    pressed: MemberVec<Node>,
    /// Blink `PointerEventManager::element_under_pointer_` мыши, если он разошёлся с элементом под
    /// мышью (`split`): из-за тапа или на время событий границ указателя.
    pointer_under: Member<Node>,
    split: GcCell<bool>,
    /// Захват указателя мыши, действующий и ожидающий (Blink `PointerEventManager::
    /// pointer_capture_target_` и `pending_pointer_capture_target_`).
    capture: Member<Node>,
    pending_capture: Member<Node>,
    /// Касания окна верхнего уровня ([`crate::touch::dispatch_touch`]).
    touch: Member<crate::touch::TouchState>,
}

fn ensure<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, UserTargets> {
    if let Some(t) = w.user_targets.get(cx) {
        return t;
    }
    let t = Gc::new(
        cx,
        UserTargets {
            hover: Member::empty(),
            active: Member::empty(),
            hovered: MemberVec::new(),
            pressed: MemberVec::new(),
            pointer_under: Member::empty(),
            split: GcCell::new(false),
            capture: Member::empty(),
            pending_capture: Member::empty(),
            touch: Member::empty(),
        },
    );
    w.user_targets.set(cx, Some(t));
    t
}

/// Касания окна верхнего уровня `w`; новый документ начинает их заново (Blink
/// `PointerEventManager::Clear`, `TouchEventManager::Clear`).
pub(crate) fn touches<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, crate::touch::TouchState> {
    let t = ensure(cx, w);
    if let Some(s) = t.touch.get(cx) {
        return s;
    }
    let s = crate::touch::TouchState::new(cx);
    t.touch.set(cx, Some(s));
    s
}

/// То же, если касания у окна уже были.
pub(crate) fn known_touches<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Gc<'s, crate::touch::TouchState>> {
    w.user_targets.get(cx)?.touch.get(cx)
}

/// Тап меняет элемент под мышью документа `doc`, а под указателем мыши остаётся `under`.
pub(crate) fn keep_pointer_under<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, under: Option<Gc<'s, Node>>) {
    let Some(w) = node::window_of(cx, doc) else { return };
    let t = ensure(cx, w);
    if !t.split.get(cx) {
        t.split.set(cx, true);
        t.pointer_under.set(cx, under);
    }
}

/// Элемент под указателем мыши, пока он разошёлся с элементом под мышью.
pub(crate) fn pointer_under<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Option<Gc<'s, Node>>> {
    let t = node::window_of(cx, doc)?.user_targets.get(cx)?;
    t.split.get(cx).then(|| t.pointer_under.get(cx))
}

/// Разошедшийся элемент под указателем мыши снят: вместо него — `under`.
pub(crate) fn set_pointer_under<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, under: Option<Gc<'s, Node>>) {
    if let Some(t) = node::window_of(cx, doc).and_then(|w| w.user_targets.get(cx)) {
        t.pointer_under.set(cx, under);
    }
}

/// [`pointer_under`]; дальше они вместе.
pub(crate) fn take_pointer_under<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Option<Gc<'s, Node>>> {
    let t = node::window_of(cx, doc)?.user_targets.get(cx)?;
    if !t.split.get(cx) {
        return None;
    }
    t.split.set(cx, false);
    let under = t.pointer_under.get(cx);
    t.pointer_under.set(cx, None);
    Some(under)
}

/// Элемент, действительно захвативший указатель мыши в документе `doc`.
pub(crate) fn capture<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    node::window_of(cx, doc)?.user_targets.get(cx)?.capture.get(cx)
}

/// Элемент, который получит следующее событие мыши документа `doc` (Blink `GetMouseCaptureTarget`).
pub(crate) fn pending_capture<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    node::window_of(cx, doc)?.user_targets.get(cx)?.pending_capture.get(cx)
}

pub(crate) fn set_capture<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, el: Option<Gc<'s, Node>>) {
    if let Some(t) = node::window_of(cx, doc).and_then(|w| w.user_targets.get(cx)) {
        t.capture.set(cx, el);
    }
}

pub(crate) fn set_pending_capture<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, el: Option<Gc<'s, Node>>) {
    if let Some(t) = node::window_of(cx, doc).and_then(|w| w.user_targets.get(cx)) {
        t.pending_capture.set(cx, el);
    }
}

/// Жест касания под элементом `target` документа окна `w` (Blink
/// `EventHandler::UpdateCrossFrameHoverActiveState`): `:hover` и, если `active`, `:active`; точка
/// мыши не меняется.
pub(crate) fn touched<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, active: bool, target: Option<Gc<'s, Node>>) {
    update(cx, w, active, target);
}

/// `:active` касания снят, `:hover` остаётся.
pub(crate) fn press_over<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let target = w.user_targets.get(cx).and_then(|t| t.hover.get(cx));
    update(cx, w, false, target);
}

fn position<'s>(cx: &mut Scope<'s, '_>, set: &MemberVec<Node>, el: Gc<'s, Node>) -> Option<usize> {
    (0..set.len(cx)).find(|&i| set.get(cx, i).is_some_and(|n| Gc::ptr_eq(n, el)))
}

/// Blink `Element::SetHovered`/`SetActive`: отметка `el`; `label` передаёт свою элементу управления
/// (`HTMLLabelElement::SetActive`, `SetHovered`, html_label_element.cc:130).
fn mark<'s>(cx: &mut Scope<'s, '_>, set: &MemberVec<Node>, el: Gc<'s, Node>, on: bool) {
    match position(cx, set, el) {
        None if on => set.push(cx, el),
        Some(i) if !on => set.remove(cx, i),
        _ => {}
    }
    if el.is_html_element("label")
        && let Some(c) = crate::forms::label_target(cx, el)
    {
        match position(cx, set, c) {
            None if on => set.push(cx, c),
            Some(i) if !on => set.remove(cx, i),
            _ => {}
        }
    }
}

/// Следующий элемент цепочки `:hover`/`:active`/`:focus-within` (Blink
/// `UserActionElementTraversal::Next`, `UserActionPseudosStopAtTopLayer`): цепочка
/// останавливается на элементе верхнего слоя.
fn chain_next<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if crate::top_layer::in_top_layer(cx, n) {
        return None;
    }
    n.parent(cx)
}

/// `n` в цепочке от `from` вверх ([`chain_next`]).
fn in_chain<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, from: Gc<'s, Node>) -> bool {
    let mut cur = Some(from);
    while let Some(c) = cur {
        if Gc::ptr_eq(c, n) {
            return true;
        }
        cur = chain_next(cx, c);
    }
    false
}

/// Отметка `on` элементам от `from` вверх, кроме цепочки `stop` (Blink: до общего предка).
fn mark_chain<'s>(cx: &mut Scope<'s, '_>, set: &MemberVec<Node>, from: Gc<'s, Node>, stop: Option<Gc<'s, Node>>, on: bool) {
    let mut cur = Some(from);
    while let Some(n) = cur.filter(|n| n.is_element()) {
        if stop.is_some_and(|s| in_chain(cx, n, s)) {
            break;
        }
        mark(cx, set, n, on);
        cur = chain_next(cx, n);
    }
}

/// Почему [`rechain`] о кадре не решает.
const TOP_LAYER: &str = "кадр решает смена верхнего слоя (`top_layer`)";

/// Blink `Element::SetIsInTopLayer` (element.cc:12077): цепочки `:hover` и `:active` через `el`
/// снимаются, флаг слоя пишется, цепочки ставятся заново — уже с остановкой на слое;
/// `:focus-within` считается по цепочке при сопоставлении.
pub(crate) fn rechain<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, on: bool) {
    let t = node::doc_of(cx, el).and_then(|d| node::window_of(cx, d)).and_then(|w| w.user_targets.get(cx));
    let focus_within = node::doc_of(cx, el)
        .and_then(|d| crate::focus::active_element(cx, d))
        .is_some_and(|f| node::is_inclusive_ancestor(cx, el, f));
    let Some(t) = t else {
        crate::top_layer::write_in_top_layer(cx, el, on);
        if focus_within {
            crate::style::pseudo_state_changed().silent(TOP_LAYER);
        }
        return;
    };
    let hover = t.hover.get(cx).filter(|_| position(cx, &t.hovered, el).is_some());
    let active = t.active.get(cx).filter(|_| position(cx, &t.pressed, el).is_some());
    if let Some(h) = hover {
        mark_chain(cx, &t.hovered, h, None, false);
    }
    if let Some(a) = active {
        mark_chain(cx, &t.pressed, a, None, false);
    }
    crate::top_layer::write_in_top_layer(cx, el, on);
    if let Some(a) = active {
        mark_chain(cx, &t.pressed, a, None, true);
    }
    if let Some(h) = hover {
        mark_chain(cx, &t.hovered, h, None, true);
    }
    if focus_within || hover.is_some() || active.is_some() {
        crate::style::pseudo_state_changed().silent(TOP_LAYER);
    }
}

/// Blink `Document::UpdateHoverActiveState(is_active, …, target)` (document.cc:9023).
fn update<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, is_active: bool, target: Option<Gc<'s, Node>>) {
    let t = ensure(cx, w);
    let doc = w.document(cx);
    let mut changed = false;
    match t.active.get(cx) {
        Some(a) if !is_active => {
            // Только цепочка: элемент управления снятого `label` остаётся `:active` (снято в
            // Chrome 157).
            mark_chain(cx, &t.pressed, a, None, false);
            t.active.set(cx, None);
            changed = true;
        }
        None if is_active => {
            if let Some(n) = target {
                mark_chain(cx, &t.pressed, n, None, true);
                t.active.set(cx, Some(n));
                changed = true;
            }
        }
        _ => {}
    }
    let old = t.hover.get(cx);
    if !match (old, target) {
        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    } {
        // Blink `old_hover_element->isConnected()`.
        let old = old.filter(|&o| Gc::ptr_eq(node::root_of(cx, o), doc));
        t.hover.set(cx, target);
        if let Some(o) = old {
            mark_chain(cx, &t.hovered, o, target, false);
        }
        if let Some(n) = target {
            mark_chain(cx, &t.hovered, n, old, true);
        }
        changed = true;
    }
    if changed {
        crate::rendering::pointed_changed(cx, w);
    }
}

/// Новый документ в окне (Blink: отметки, `LastFocusType` и `HadKeyboardEvent` — у документа;
/// `MouseEventManager::Clear` оставляет последнюю точку мыши).
pub(crate) fn document_replaced(cx: &mut Scope<'_, '_>, w: Gc<'_, Window>) {
    w.user_targets.set(cx, None);
    w.user_input().set(UserInput { point: w.user_input().get().point, ..UserInput::default() });
}

/// Проверка попадания события мыши `input` дала `target`: состояния ставятся до рассылки (Blink
/// `EventHandler::HitTestResultInFrame`; нажатие — `kActive`, отпускание — `kRelease`, движение
/// с нажатой кнопкой — `kMove | kActive`).
pub(crate) fn hit_tested<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, input: &MouseInput, target: Option<Gc<'s, Node>>) {
    let mut s = w.user_input().get();
    match input.action {
        MouseAction::Down => s.pressed = true,
        MouseAction::Up => s.pressed = false,
        MouseAction::Move => {}
    }
    s.point = Some((input.x, input.y));
    w.user_input().set(s);
    let target = chain_start(cx, target, (input.x, input.y));
    update(cx, w, s.pressed, target);
}

/// Кнопка мыши нажата (Blink `MouseEventManager::MousePressed`).
pub(crate) fn pressed(w: Gc<'_, Window>) -> bool {
    w.user_input().get().pressed
}

/// Мышь ушла из кадра окна `w`: `:hover` снят, точка неизвестна (Blink `kMouseLeave` →
/// `UpdateHoverActiveState(…, nullptr)`, затем `SetLastMousePositionAsUnknown`).
pub(crate) fn left<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let mut s = w.user_input().get();
    s.point = None;
    w.user_input().set(s);
    update(cx, w, s.pressed, None);
}

/// Начало кадра (Blink `WebFrameWidgetImpl::BeginMainFrame` → `MouseEventManager::
/// RecomputeMouseHoverStateIfNeeded`, web_frame_widget_impl.cc:3064-3067,
/// mouse_event_manager.cc:376-430): после раскладок или конца прокрутки — поддельное движение мыши
/// в последнюю точку ([`crate::pointer::fake_move`]: `:hover` и события границ без
/// `pointermove`/`mousemove`), только от окна верхнего уровня — в кадр под точкой оно спускается само.
/// Метка снимается до проверки точки (:382): до первого события мыши
/// (`is_mouse_position_unknown_`, :385) — ничего. Снятый элемент под указателем без раскладки — только
/// `:hover` (`Document::HoveredElementDetached` → `EventHandler::ScheduleHoverStateUpdate` →
/// `HoverTimerFired`, event_handler.cc:2388-2394, 2422-2439: без событий).
pub(crate) fn begin_frame<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let mut s = w.user_input().get();
    let layouts = crate::style::layout_count_for_testing();
    let hover_dirty = s.scrolled || s.layouts != layouts;
    let detached = s.dirty;
    if !hover_dirty && !detached {
        return;
    }
    s.dirty = false;
    s.scrolled = false;
    s.layouts = layouts;
    w.user_input().set(s);
    let Some((x, y)) = s.point else { return };
    if hover_dirty && w.parent_window(cx).is_none() {
        // Условия Blink (mouse_event_manager.cc:391-413): страница активна (`FocusController::
        // IsActive`; у Untra — всегда, как `document.hasFocus()`), курсор виден (`Page::
        // IsCursorVisible`, по умолчанию да), нет захвата указателя (pointer lock) и перетаскивания
        // (`DragController`) — их в Untra нет.
        crate::pointer::fake_move(cx, w, x, y, s.pressed);
        return;
    }
    if !detached {
        return;
    }
    let doc = w.document(cx);
    let target = crate::pointer::hit(cx, doc, x, y);
    let target = chain_start(cx, target, (x, y));
    update(cx, w, s.pressed, target);
}

/// Начало цепочек `:hover` и `:active`: над подложкой диалога — никого ([`crate::style::over_backdrop`]).
fn chain_start<'s>(cx: &mut Scope<'s, '_>, target: Option<Gc<'s, Node>>, at: (f64, f64)) -> Option<Gc<'s, Node>> {
    target.filter(|&t| !crate::style::over_backdrop(cx, t, at))
}

/// Конец прокрутки области узла `n` (документ — окно; Blink `ScrollableArea::OnScrollFinished` →
/// `LocalFrameRoot().GetEventHandler().MarkHoverStateDirty()`, scrollable_area.cc:1206-1211):
/// метка у окна корневого кадра, поддельное движение — в начале следующего кадра.
pub(crate) fn scroll_finished<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) {
    let Some(doc) = node::doc_of(cx, n) else { return };
    let Some(mut w) = node::window_of(cx, doc) else { return };
    while let Some(p) = w.parent_window(cx) {
        w = p;
    }
    let mut s = w.user_input().get();
    s.scrolled = true;
    w.user_input().set(s);
    if s.point.is_some() {
        event_loop::request_frame(cx);
    }
}

/// Конец кадра (Blink: раскладка жизненного цикла): раскладка изменилась — `:hover` проверит
/// следующий кадр.
pub(crate) fn end_frame<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let s = w.user_input().get();
    let Some((x, y)) = s.point else { return };
    let doc = w.document(cx);
    crate::style::elements_at_point(cx, doc, x, y);
    if s.dirty || s.scrolled || s.layouts != crate::style::layout_count_for_testing() {
        event_loop::request_frame(cx);
    }
}

/// Перед снятием `n` (с `children_only` — только его детей): у снимаемых элементов нет отметок,
/// концы цепочек переходят к оставшемуся предку (Blink `Document::HoveredElementDetached`,
/// `ActiveChainNodeDetached`, document.cc:5883). `display: none` отметок не снимает до кадра
/// (снято в Chrome 157). Элемент управления вне снимаемого поддерева отметку `label` сохраняет: Blink
/// `UserActionElementSet::DidDetach` снимает её только у самого элемента (снято там же).
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, children_only: bool) {
    let Some(doc) = node::doc_of(cx, n) else { return };
    let Some(w) = node::window_of(cx, doc) else { return };
    let top = crate::submission::top(cx, w);
    crate::touch::subtree_removed(cx, top, n, children_only);
    let Some(t) = w.user_targets.get(cx) else { return };
    crate::pointer::subtree_removed(cx, doc, n, children_only);
    let gone = |cx: &mut Scope<'s, '_>, e: Gc<'s, Node>| {
        !(children_only && Gc::ptr_eq(e, n)) && node::is_inclusive_ancestor(cx, n, e)
    };
    let rest = if children_only { Some(n) } else { n.parent(cx) }.filter(|p| p.is_element());
    let mut changed = false;
    if t.hover.get(cx).is_some_and(|e| gone(cx, e)) {
        t.hover.set(cx, rest);
        let mut s = w.user_input().get();
        s.dirty = true;
        w.user_input().set(s);
    }
    if t.active.get(cx).is_some_and(|e| gone(cx, e)) {
        t.active.set(cx, rest);
    }
    for set in [&t.hovered, &t.pressed] {
        for i in (0..set.len(cx)).rev() {
            if set.get(cx, i).is_some_and(|e| gone(cx, e)) {
                set.remove(cx, i);
                changed = true;
            }
        }
    }
    if changed {
        crate::rendering::pointed_changed(cx, w);
    }
}

/// Blink `Node::UpdateHadKeyboardEvent` (keyboard_event_manager.cc:357): перед `keydown` без
/// Ctrl, Alt и Meta.
pub(crate) fn key_down<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) {
    let mut s = window.user_input().get();
    if !s.keyboard {
        s.keyboard = true;
        window.user_input().set(s);
        let doc = window.document(cx);
        crate::rendering::pseudo_state_changed(cx, doc);
    }
}

/// Фокус документа `doc` поставлен способом `ty` (Blink `Document::SetFocusedElement`,
/// `Element::SetFocused`).
pub(crate) fn focused<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, ty: FocusType) {
    let Some(w) = node::window_of(cx, doc) else { return };
    let mut s = w.user_input().get();
    match ty {
        FocusType::Mouse => {
            s.last_mouse = true;
            s.keyboard = false;
        }
        FocusType::Keyboard => s.last_mouse = false,
        FocusType::Script => {}
    }
    w.user_input().set(s);
}

/// Состояния документа: отметки мыши, нажатый пробелом, в фокусе и видимость фокуса.
pub(crate) struct Targets<'s> {
    mouse: Option<Gc<'s, UserTargets>>,
    pub(crate) key_active: Option<Gc<'s, Node>>,
    pub(crate) focus: Option<Gc<'s, Node>>,
    pub(crate) focus_visible: bool,
}

impl<'s> Targets<'s> {
    pub(crate) fn of(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Targets<'s> {
        let mut t = Targets { mouse: None, key_active: None, focus: None, focus_visible: false };
        let Some(w) = node::window_of(cx, doc) else { return t };
        t.mouse = w.user_targets.get(cx);
        let Some(rare) = doc.rare(cx) else { return t };
        let input = w.user_input().get();
        t.key_active = rare.key_active.get(cx);
        t.focus = crate::focus::active_element(cx, doc);
        t.focus_visible =
            t.focus.is_some_and(|f| !input.last_mouse || input.keyboard || virtual_keyboard(cx, f));
        t
    }

    /// Обходит элементы с отметкой `:hover` (`hover`) или `:active`.
    pub(crate) fn marked(&self, cx: &mut Scope<'s, '_>, hover: bool, mut f: impl FnMut(&mut Scope<'s, '_>, Gc<'s, Node>)) {
        let Some(t) = self.mouse else { return };
        let set = if hover { &t.hovered } else { &t.pressed };
        for i in 0..set.len(cx) {
            if let Some(n) = set.get(cx, i) {
                f(cx, n);
            }
        }
    }
}

/// Blink `Element::MayTriggerVirtualKeyboard`: корень правки или текстовый элемент управления.
/// Снимок берётся и внутри пересчёта стилей, поэтому стиль здесь не читается.
fn virtual_keyboard<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    crate::text_edit::is_text_control(cx, el)
        || (!el.is_html_element("input")
            && !el.is_html_element("textarea")
            && crate::rich_edit::mode_unstyled(cx, el).is_some())
}

/// Состояние `state` элемента `el`.
pub(crate) fn matches<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, state: UserState) -> bool {
    let Some(doc) = node::doc_of(cx, el) else { return false };
    let t = Targets::of(cx, doc);
    let is = |n: Option<Gc<'s, Node>>| n.is_some_and(|n| Gc::ptr_eq(n, el));
    let chain = |cx: &mut Scope<'s, '_>, n: Option<Gc<'s, Node>>| n.is_some_and(|n| in_chain(cx, el, n));
    match state {
        UserState::Hover => t.mouse.is_some_and(|m| position(cx, &m.hovered, el).is_some()),
        UserState::Active => is(t.key_active) || t.mouse.is_some_and(|m| position(cx, &m.pressed, el).is_some()),
        UserState::Focus => is(t.focus),
        UserState::FocusVisible => t.focus_visible && is(t.focus),
        UserState::FocusWithin => chain(cx, t.focus),
    }
}

/// Псевдокласс состояния по имени (для `matches()`/`querySelector()`).
pub(crate) fn by_name(name: &str) -> Option<UserState> {
    Some(match name {
        "hover" => UserState::Hover,
        "active" => UserState::Active,
        "focus" => UserState::Focus,
        "focus-visible" => UserState::FocusVisible,
        "focus-within" => UserState::FocusWithin,
        _ => return None,
    })
}
