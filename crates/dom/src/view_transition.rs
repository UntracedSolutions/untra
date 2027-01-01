//! View Transitions одного документа (CSS View Transitions 1–2; Blink 157
//! `core/view_transition/`): `document.startViewTransition`, `Element.startViewTransition`,
//! `activeViewTransition`, `ViewTransition`, `ViewTransitionTypeSet`.
//!
//! Перенос автомата Blink `ViewTransition` (состояния, `AdvanceTo`, `ProcessCurrentState`,
//! `SkipTransition`), его скриптовой части `DOMViewTransition` (промисы, вызов колбэка) и
//! `ViewTransitionSupplement` документа (текущий переход документа, переходы элементов,
//! очередь захваченных, ожидающие колбэка пропущенные). Здесь это один объект кучи
//! [`ViewTransition`] и [`Supplement`] в `NodeRare` документа.
//!
//! Модель там, где у untra нет компоновщика (`SPEC.md`, «View Transitions»): захват — список
//! имён `view-transition-name` у элементов с боксом в поддереве корня перехода (дубль —
//! провал захвата/старта); фиксация кадра с запросом захвата — конец `update_the_rendering`
//! этого кадра; прямоугольники захвата приходят задачей после фиксации; анимации
//! псевдоэлементов — 0.25 s (UA `::view-transition-group`) от первого кадра анимации, если
//! есть хоть одно имя. Переходы между документами (навигация) в срез не входят.

use crate::node::{self, Node};
use crate::{Dom, Window};
use std::time::Duration;
use untra_bindings::{ViewTransitionMethods, ViewTransitionOptions, ViewTransitionTypeSetMethods};
use untra_js::{
    Args, Fallible, Gc, GcCell, JsFunction, JsPromise, JsValue, Member, MemberVec, Root, Scope, ScriptPromise, Trace,
    TracedPromise, TracedRef, Wrappable, WrapperSlot,
    event_loop::{self, TaskSource},
};

/// Blink `ViewTransition::State` без состояний навигации и без `kCaptured` (в него ведёт только
/// `OnCapturePhaseComplete` при выключенном раннем колбэке или переходе не из скрипта).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Initial,
    CaptureTagDiscovery,
    CaptureRequestPending,
    Capturing,
    CaptureCommitted,
    DomCallbackRunning,
    DomCallbackFinished,
    WaitingForCaptureRects,
    AnimateTagDiscovery,
    AnimateRequestPending,
    Animating,
    PendingDone,
    Finished,
    Aborted,
    TimedOut,
}

impl State {
    fn is_terminal(self) -> bool {
        matches!(self, State::Finished | State::Aborted | State::TimedOut)
    }

    /// Blink `CanAdvanceTo`.
    fn can_advance_to(self, to: State) -> bool {
        use State::*;
        match self {
            Initial => matches!(to, CaptureTagDiscovery | Aborted),
            CaptureTagDiscovery => matches!(to, CaptureRequestPending | Aborted),
            CaptureRequestPending => matches!(to, Capturing | Aborted),
            Capturing => matches!(to, CaptureCommitted | Aborted),
            CaptureCommitted => matches!(to, DomCallbackRunning | Aborted),
            DomCallbackRunning => matches!(to, DomCallbackFinished | Aborted),
            DomCallbackFinished => matches!(to, AnimateTagDiscovery | WaitingForCaptureRects | Aborted),
            WaitingForCaptureRects => matches!(to, AnimateTagDiscovery | Aborted),
            AnimateTagDiscovery => matches!(to, AnimateRequestPending | Aborted),
            AnimateRequestPending => matches!(to, Animating | Aborted),
            Animating => matches!(to, PendingDone | Aborted),
            PendingDone => matches!(to, Finished | Aborted),
            Aborted => to == TimedOut,
            Finished | TimedOut => false,
        }
    }

    /// Blink `StateRunsInViewTransitionStepsDuringMainFrame`.
    fn runs_during_main_frame(self) -> bool {
        matches!(self, State::CaptureTagDiscovery | State::CaptureRequestPending | State::Animating)
    }

    /// Blink `WaitsForNotification`.
    fn waits_for_notification(self) -> bool {
        matches!(
            self,
            State::Capturing
                | State::DomCallbackRunning
                | State::CaptureCommitted
                | State::WaitingForCaptureRects
                | State::PendingDone
        )
    }
}

/// Blink `ViewTransition::PromiseResponse`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Response {
    Resolve,
    RejectAbort,
    RejectInvalidState,
    RejectTimeout,
}

/// Blink `ViewTransitionSkipReason` (тексты — `SkipReasonToString`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Reason {
    Expected,
    UserSkipped,
    NewTransitionStarted,
    DocumentHidden,
    NoView,
    Timeout,
    UnsupportedCapture,
    CaptureFailed,
    StartFailed,
    SnapshotRootChangedSize,
    ContextDestroyed,
    IncompatibleStyle,
    PostPrePaintFailed,
}

impl Reason {
    fn text(self) -> &'static str {
        match self {
            Reason::Expected => "",
            Reason::UserSkipped => "skipTransition() called",
            Reason::NewTransitionStarted => "New ViewTransition started",
            Reason::DocumentHidden => "Document hidden",
            Reason::NoView => "Document attached view missing",
            Reason::Timeout => "DOM update timed out",
            Reason::UnsupportedCapture => "Unsupported layout or style",
            Reason::CaptureFailed => "Snapshot capture failed",
            Reason::StartFailed => "Animation start failed",
            Reason::SnapshotRootChangedSize => "Viewport size changed",
            Reason::ContextDestroyed => "Document destroyed",
            Reason::IncompatibleStyle => "Incompatible style on scope element",
            Reason::PostPrePaintFailed => "Prepaint layout check failed",
        }
    }
}

/// Blink `DOMViewTransition::DOMCallbackResult`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CallbackResult {
    NotInvoked,
    Running,
    Succeeded,
    Failed,
}

/// Состояние `PromiseProperty` Blink.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Settled {
    Pending,
    Resolved,
    Rejected,
}

/// Промисы `DOMViewTransition`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Which {
    Finished = 0,
    Ready = 1,
    Updated = 2,
}

/// Длительность анимаций псевдоэлементов перехода (UA `::view-transition-group(*)`).
const ANIMATION: Duration = Duration::from_millis(250);
/// Blink `ViewTransition::PauseRendering`: таймаут колбэка.
const PAUSE_TIMEOUT: Duration = Duration::from_secs(4);

/// Скалярное состояние перехода.
struct Flags {
    state: State,
    /// Blink `transition_token_`/`Id()`: порядок захваченных переходов.
    id: u64,
    has_document_scope: bool,
    /// Blink `pending_skip_view_transitions_` с ответом и причиной.
    pending_skip: Option<(Response, Reason)>,
    in_main_lifecycle_update: bool,
    first_animating_frame: bool,
    capture_rects_received: bool,
    pending_dom_callback: bool,
    /// Blink `wait_until_counter_` (`waitUntil` ещё не в привязках — SPEC).
    wait_until: u32,
    /// Blink `rendering_paused_scope_`; поколение отличает свой таймаут от прежнего.
    paused: bool,
    pause_generation: u32,
    /// Зарегистрирован на фиксацию кадра (Blink `RegisterForCommitObservation`).
    commit_observer: bool,
    /// У `DOMViewTransition` есть `PromiseProperty` (был контекст исполнения при создании).
    has_promises: bool,
    callback_result: CallbackResult,
    settled: [Settled; 3],
    /// Есть ли имена у старого и нового состояния (группы псевдоэлементов).
    has_names: bool,
    /// Размер окна при захвате (Blink `snapshot_root_layout_size_at_capture_`).
    root_size_at_capture: Option<(u32, u32)>,
    /// Начало анимаций (время кадра).
    animating_since: Option<Duration>,
}

/// Blink `ViewTransition` вместе с `DOMViewTransition` (обёртка `ViewTransition`).
#[derive(Trace)]
pub struct ViewTransition {
    wrapper: WrapperSlot,
    document: Member<Node>,
    /// Blink `scope_`: элемент перехода элемента; у перехода документа — пусто (корень —
    /// `documentElement` в момент запроса).
    scope: Member<Node>,
    /// Blink `delegate_` — дополнение документа; у пропущенного при создании — пусто.
    delegate: Member<Supplement>,
    /// Контекст исполнения (Blink `execution_context_`); снятое окно — снятый контекст.
    context: Member<Window>,
    callback: TracedRef,
    types: Member<ViewTransitionTypeSet>,
    finished: TracedPromise,
    ready: TracedPromise,
    updated: TracedPromise,
    blocking: Member<ViewTransition>,
    blocked_on: Member<ViewTransition>,
    #[no_trace]
    flags: GcCell<Flags>,
}

impl Wrappable for ViewTransition {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ViewTransition"
    }
}

/// Blink `ViewTransitionTypeSet`: упорядоченное множество строк.
#[derive(Trace)]
pub struct ViewTransitionTypeSet {
    wrapper: WrapperSlot,
    #[no_trace]
    types: GcCell<Vec<String>>,
}

impl Wrappable for ViewTransitionTypeSet {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ViewTransitionTypeSet"
    }
}

/// Blink `ViewTransitionSupplement` документа.
#[derive(Trace)]
pub struct Supplement {
    document_transition: Member<ViewTransition>,
    /// Переходы элементов в порядке создания (Blink `element_transitions_`).
    element_transitions: MemberVec<ViewTransition>,
    /// Blink `skipped_with_pending_dom_callback_` (ключ — `Scope()`).
    skipped_pending: MemberVec<ViewTransition>,
    /// Blink `captured_transitions_`.
    captured: MemberVec<ViewTransition>,
}

/// Список переходов на время шага (GC-ссылки — только в полях объектов кучи).
#[derive(Trace)]
struct Bag {
    v: MemberVec<ViewTransition>,
}

thread_local! {
    static NEXT_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
    /// Время текущего кадра (для анимаций псевдоэлементов).
    static FRAME_TIME: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

fn flags<'s, R>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>, f: impl FnOnce(&mut Flags) -> R) -> R {
    t.flags.with(cx, f)
}

fn state<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> State {
    flags(cx, t, |f| f.state)
}

fn is_done<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> bool {
    state(cx, t).is_terminal()
}

/// Окно документа, если оно не снято (Blink `document_->View()`).
fn view<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Window>> {
    node::window_of(cx, doc).filter(|w| !w.is_closed(cx))
}

/// Живой контекст исполнения перехода.
fn context<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> Option<Gc<'s, Window>> {
    t.context.get(cx).filter(|w| !w.is_closed(cx))
}

fn document<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> Gc<'s, Node> {
    t.document.get(cx).expect("документ перехода")
}

/// Blink `ViewTransition::Scope()`.
fn scope_element<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> Option<Gc<'s, Node>> {
    if let Some(s) = t.scope.get(cx) {
        return Some(s);
    }
    let doc = document(cx, t);
    crate::document::document_element(cx, doc)
}

fn schedule_animation<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) {
    let doc = document(cx, t);
    if view(cx, doc).is_some() {
        event_loop::request_frame(cx);
    }
}

fn is_document_element<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let Some(doc) = Node::owner_document(el, cx) else { return false };
    crate::document::document_element(cx, doc).is_some_and(|d| Gc::ptr_eq(d, el))
}

fn supplement<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Supplement>> {
    doc.rare(cx)?.view_transitions.get(cx)
}

fn ensure_supplement<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Gc<'s, Supplement> {
    if let Some(s) = supplement(cx, doc) {
        return s;
    }
    let s = Gc::new(
        cx,
        Supplement {
            document_transition: Member::empty(),
            element_transitions: MemberVec::new(),
            skipped_pending: MemberVec::new(),
            captured: MemberVec::new(),
        },
    );
    doc.ensure_rare(cx).view_transitions.set(cx, Some(s));
    s
}

/// Создание объекта (общая часть двух конструкторов Blink).
fn create<'s>(
    cx: &mut Scope<'s, '_>,
    element: Gc<'s, Node>,
    scope: Option<Gc<'s, Node>>,
    callback: Option<JsFunction<'s>>,
    types: Option<Vec<String>>,
    delegate: Option<Gc<'s, Supplement>>,
) -> Gc<'s, ViewTransition> {
    let doc = Node::owner_document(element, cx).expect("документ элемента");
    let window = node::execution_window(cx, doc).filter(|w| !w.is_closed(cx));
    let id = NEXT_ID.with(|n| {
        let id = n.get();
        n.set(id + 1);
        id
    });
    let has_document_scope = is_document_element(cx, element);
    let t = Gc::new(
        cx,
        ViewTransition {
            wrapper: WrapperSlot::new(),
            document: Member::empty(),
            scope: Member::empty(),
            delegate: Member::empty(),
            context: Member::empty(),
            callback: TracedRef::empty(),
            types: Member::empty(),
            finished: TracedPromise::empty(),
            ready: TracedPromise::empty(),
            updated: TracedPromise::empty(),
            blocking: Member::empty(),
            blocked_on: Member::empty(),
            flags: GcCell::new(Flags {
                state: State::Initial,
                id,
                has_document_scope,
                pending_skip: None,
                in_main_lifecycle_update: false,
                first_animating_frame: true,
                capture_rects_received: false,
                pending_dom_callback: false,
                wait_until: 0,
                paused: false,
                pause_generation: 0,
                commit_observer: false,
                has_promises: window.is_some(),
                callback_result: CallbackResult::NotInvoked,
                settled: [Settled::Pending; 3],
                has_names: false,
                root_size_at_capture: None,
                animating_since: None,
            }),
        },
    );
    t.document.set(cx, Some(doc));
    t.scope.set(cx, scope);
    t.delegate.set(cx, delegate);
    t.context.set(cx, window);
    t.callback.set(cx, callback.map(Into::into));
    // Blink `InitTypes`.
    let set = Gc::new(cx, ViewTransitionTypeSet { wrapper: WrapperSlot::new(), types: GcCell::new(Vec::new()) });
    for ty in types.unwrap_or_default() {
        set.add_internal(cx, ty);
    }
    t.types.set(cx, Some(set));
    // `PromiseProperty` создаются вместе с `DOMViewTransition` — в мире окна контекста.
    if let Some(w) = window {
        let global = untra_js::to_js(cx, w);
        untra_js::with_context_of(cx, global, |cx| {
            for slot in [&t.finished, &t.ready, &t.updated] {
                let p = JsPromise::new(cx);
                slot.set(cx, p);
            }
        });
    }
    t
}

/// Blink `ViewTransition::CreateFromScript`.
fn create_from_script<'s>(
    cx: &mut Scope<'s, '_>,
    element: Gc<'s, Node>,
    callback: Option<JsFunction<'s>>,
    types: Option<Vec<String>>,
    delegate: Gc<'s, Supplement>,
    previously_active: Option<Gc<'s, ViewTransition>>,
) -> Gc<'s, ViewTransition> {
    let scope = (!is_document_element(cx, element)).then_some(element);
    let t = create(cx, element, scope, callback, types, Some(delegate));
    match previously_active {
        Some(prev) if flags(cx, prev, |f| f.pending_dom_callback) => {
            prev.blocking.set(cx, Some(t));
            t.blocked_on.set(cx, Some(prev));
        }
        _ => process_current_state(cx, t),
    }
    t
}

/// Blink `ViewTransition::CreateSkipped`: без дополнения, корень — сам элемент.
fn create_skipped<'s>(
    cx: &mut Scope<'s, '_>,
    element: Gc<'s, Node>,
    callback: Option<JsFunction<'s>>,
    response: Response,
    reason: Reason,
    types: Option<Vec<String>>,
) -> Gc<'s, ViewTransition> {
    let t = create(cx, element, Some(element), callback, types, None);
    skip_transition(cx, t, response, reason);
    t
}

/// Blink `ViewTransitionSupplement::StartViewTransitionForElement` и `StartTransition`.
pub(crate) fn start<'s>(
    cx: &mut Scope<'s, '_>,
    element: Gc<'s, Node>,
    callback: Option<JsFunction<'s>>,
    types: Option<Vec<String>>,
) -> Gc<'s, ViewTransition> {
    let doc = Node::owner_document(element, cx).expect("документ элемента");
    let sup = ensure_supplement(cx, doc);
    let for_document = is_document_element(cx, element);
    let mut active = get_transition(cx, sup, element);
    if let Some(a) = active {
        skip_transition(cx, a, Response::RejectAbort, Reason::NewTransitionStarted);
    } else {
        active = find_scoped(cx, &sup.skipped_pending, element);
    }
    let connected = <Node as untra_bindings::NodeMethods<Dom>>::is_connected(element, cx);
    if !connected || view(cx, doc).is_none() {
        return create_skipped(cx, element, callback, Response::RejectInvalidState, Reason::UnsupportedCapture, types);
    }
    let t = create_from_script(cx, element, callback, types, sup, active);
    if for_document {
        sup.document_transition.set(cx, Some(t));
    } else {
        sup.element_transitions.push(cx, t);
    }
    let window = node::window_of(cx, doc);
    if !crate::frames::page_visible(cx, window) {
        skip_transition(cx, t, Response::RejectInvalidState, Reason::DocumentHidden);
    }
    t
}

/// `startViewTransition(options)`.
pub(crate) fn start_with_options<'s>(
    cx: &mut Scope<'s, '_>,
    element: Gc<'s, Node>,
    options: ViewTransitionOptions<'s>,
) -> Gc<'s, ViewTransition> {
    start(cx, element, options.update, options.types)
}

/// Blink `ViewTransitionSupplement::activeViewTransition(Document&)`.
pub(crate) fn active_for_document<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, ViewTransition>> {
    supplement(cx, doc)?.document_transition.get(cx)
}

/// Blink `ScopedViewTransition::activeViewTransition` (`ViewTransitionUtils::GetTransition`).
pub(crate) fn active_for_element<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, ViewTransition>> {
    let doc = Node::owner_document(el, cx)?;
    let sup = supplement(cx, doc)?;
    get_transition(cx, sup, el).filter(|t| !is_done(cx, *t))
}

/// Blink `ViewTransitionSupplement::GetTransition(const Element&)`.
fn get_transition<'s>(cx: &mut Scope<'s, '_>, sup: Gc<'s, Supplement>, el: Gc<'s, Node>) -> Option<Gc<'s, ViewTransition>> {
    if is_document_element(cx, el) {
        return sup.document_transition.get(cx);
    }
    find_scoped(cx, &sup.element_transitions, el)
}

fn find_scoped<'s>(cx: &mut Scope<'s, '_>, list: &MemberVec<ViewTransition>, el: Gc<'s, Node>) -> Option<Gc<'s, ViewTransition>> {
    position_scoped(cx, list, el).and_then(|i| list.get(cx, i))
}

fn position_scoped<'s>(cx: &mut Scope<'s, '_>, list: &MemberVec<ViewTransition>, el: Gc<'s, Node>) -> Option<usize> {
    for i in 0..list.len(cx) {
        let Some(t) = list.get(cx, i) else { continue };
        if scope_element(cx, t).is_some_and(|s| Gc::ptr_eq(s, el)) {
            return Some(i);
        }
    }
    None
}

fn remove_from<'s>(cx: &mut Scope<'s, '_>, list: &MemberVec<ViewTransition>, t: Gc<'s, ViewTransition>) {
    if let Some(i) = (0..list.len(cx)).find(|&i| list.get(cx, i).is_some_and(|x| Gc::ptr_eq(x, t))) {
        list.remove(cx, i);
    }
}

fn remove_scoped<'s>(cx: &mut Scope<'s, '_>, list: &MemberVec<ViewTransition>, el: Gc<'s, Node>) {
    if let Some(i) = position_scoped(cx, list, el) {
        list.remove(cx, i);
    }
}

/// Все переходы дополнения: документа, затем элементов (Blink `ForEachTransition`).
fn transitions<'s>(cx: &mut Scope<'s, '_>, sup: Gc<'s, Supplement>) -> Gc<'s, Bag> {
    let bag = Gc::new(cx, Bag { v: MemberVec::new() });
    if let Some(t) = sup.document_transition.get(cx) {
        bag.v.push(cx, t);
    }
    for i in 0..sup.element_transitions.len(cx) {
        if let Some(t) = sup.element_transitions.get(cx, i) {
            bag.v.push(cx, t);
        }
    }
    bag
}

// --- Дополнение документа (Blink `ViewTransitionSupplement` как `Delegate`). ---

/// Blink `OnTransitionFinished`.
fn on_transition_finished<'s>(cx: &mut Scope<'s, '_>, sup: Gc<'s, Supplement>, t: Gc<'s, ViewTransition>) {
    remove_from(cx, &sup.captured, t);
    if sup.document_transition.get(cx).is_some_and(|d| Gc::ptr_eq(d, t)) {
        sup.document_transition.set(cx, None);
    } else if let Some(scope) = t.scope.get(cx) {
        remove_scoped(cx, &sup.element_transitions, scope);
    }
    if !sup.captured.is_empty(cx) && !has_active_captures(cx, sup) {
        advance_captured(cx, sup);
    }
}

/// Blink `HasActiveCaptures`.
fn has_active_captures<'s>(cx: &mut Scope<'s, '_>, sup: Gc<'s, Supplement>) -> bool {
    let all = transitions(cx, sup);
    for i in 0..all.v.len(cx) {
        let Some(t) = all.v.get(cx, i) else { continue };
        if state(cx, t) == State::Capturing
            && !(0..sup.captured.len(cx)).any(|j| sup.captured.get(cx, j).is_some_and(|c| Gc::ptr_eq(c, t)))
        {
            return true;
        }
    }
    false
}

/// Blink `AdvanceCapturedTransitions` (ранний колбэк включён: переходы только из скрипта).
fn advance_captured<'s>(cx: &mut Scope<'s, '_>, sup: Gc<'s, Supplement>) {
    let local = Gc::new(cx, Bag { v: MemberVec::new() });
    let mut items: Vec<(u64, usize)> = Vec::new();
    for i in 0..sup.captured.len(cx) {
        let t = sup.captured.get(cx, i).expect("захваченный переход");
        items.push((flags(cx, t, |f| f.id), i));
    }
    items.sort_unstable();
    for &(_, i) in &items {
        let t = sup.captured.get(cx, i).expect("захваченный переход");
        local.v.push(cx, t);
    }
    while !sup.captured.is_empty(cx) {
        sup.captured.remove(cx, 0);
    }
    for i in 0..local.v.len(cx) {
        let t = local.v.get(cx, i).expect("захваченный переход");
        on_capture_committed(cx, t);
    }
}

/// Blink `OnDOMCallbackReadyToRun`.
fn on_dom_callback_ready_to_run<'s>(cx: &mut Scope<'s, '_>, sup: Gc<'s, Supplement>, t: Gc<'s, ViewTransition>) {
    if state(cx, t) != State::Capturing {
        return;
    }
    sup.captured.push(cx, t);
    if !has_active_captures(cx, sup) {
        advance_captured(cx, sup);
    }
}

// --- Автомат (Blink `ViewTransition`). ---

/// Blink `ViewTransition::SkipTransition`.
fn skip_transition<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>, response: Response, reason: Reason) {
    debug_assert_ne!(response, Response::Resolve);
    let terminal = flags(cx, t, |f| {
        f.pending_skip = None;
        f.state.is_terminal()
    });
    if terminal {
        return;
    }
    resume_rendering(cx, t);
    flags(cx, t, |f| f.commit_observer = false);
    if let Some(sup) = t.delegate.get(cx) {
        on_transition_finished(cx, sup, t);
    }
    did_skip_transition(cx, t, response, reason);
    advance_to(cx, t, State::Aborted);
}

/// Blink `SkipTransitionSoon`: пропуск на ближайших шагах перехода.
fn skip_transition_soon<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>, response: Response, reason: Reason) {
    flags(cx, t, |f| f.pending_skip = Some((response, reason)));
}

/// Blink `AdvanceTo`: `true` — продолжать `ProcessCurrentState` сейчас.
fn advance_to<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>, to: State) -> bool {
    debug_assert!(t.blocked_on.get(cx).is_none() || to == State::Aborted);
    let (runs_now, in_main) = flags(cx, t, |f| {
        debug_assert!(f.state.can_advance_to(to), "{:?} -> {to:?}", f.state);
        f.state = to;
        (to.runs_during_main_frame(), f.in_main_lifecycle_update)
    });
    if runs_now != in_main {
        if !in_main {
            debug_assert!(!to.is_terminal());
            schedule_animation(cx, t);
        } else {
            debug_assert!(to.is_terminal() || to.waits_for_notification());
        }
        return false;
    }
    true
}

/// Blink `ProcessCurrentState`.
fn process_current_state<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) {
    loop {
        let next = match state(cx, t) {
            State::Initial => advance_to(cx, t, State::CaptureTagDiscovery),
            State::CaptureTagDiscovery => {
                if unsupported_capture(cx, t) {
                    skip_transition(cx, t, Response::RejectInvalidState, Reason::UnsupportedCapture);
                    false
                } else {
                    advance_to(cx, t, State::CaptureRequestPending)
                }
            }
            State::CaptureRequestPending => {
                if !capture(cx, t) {
                    skip_transition(cx, t, Response::RejectInvalidState, Reason::CaptureFailed);
                    false
                } else {
                    flags(cx, t, |f| f.commit_observer = true);
                    advance_to(cx, t, State::Capturing)
                }
            }
            State::CaptureCommitted => {
                // Ранний колбэк (`IsEarlyCallbackEnabled`): переходы — только из скрипта.
                if t.delegate.get(cx).is_none() {
                    false
                } else {
                    invoke_dom_change_callback(cx, t);
                    !is_done(cx, t) && advance_to(cx, t, State::DomCallbackRunning)
                }
            }
            State::DomCallbackFinished => advance_to(cx, t, State::WaitingForCaptureRects),
            State::WaitingForCaptureRects => {
                let doc = document(cx, t);
                if !flags(cx, t, |f| f.capture_rects_received) {
                    false
                } else if view(cx, doc).is_none() {
                    skip_transition(cx, t, Response::RejectAbort, Reason::NoView);
                    false
                } else {
                    advance_to(cx, t, State::AnimateTagDiscovery)
                }
            }
            State::AnimateTagDiscovery => {
                lifecycle_update(cx, t);
                if is_done(cx, t) || unsupported_capture(cx, t) {
                    skip_transition(cx, t, Response::RejectInvalidState, Reason::UnsupportedCapture);
                    false
                } else if root_changed_size(cx, t) {
                    skip_transition(cx, t, Response::RejectInvalidState, Reason::SnapshotRootChangedSize);
                    false
                } else {
                    advance_to(cx, t, State::AnimateRequestPending)
                }
            }
            State::AnimateRequestPending => {
                if unsupported_capture(cx, t) || !start_animation(cx, t) {
                    skip_transition(cx, t, Response::RejectInvalidState, Reason::StartFailed);
                    false
                } else {
                    lifecycle_update(cx, t);
                    if is_done(cx, t) {
                        false
                    } else if !post_pre_paint(cx, t) {
                        skip_transition(cx, t, Response::RejectInvalidState, Reason::PostPrePaintFailed);
                        false
                    } else {
                        resume_rendering(cx, t);
                        let next = advance_to(cx, t, State::Animating);
                        at_microtask(cx, t, Response::Resolve, Reason::Expected, Which::Ready);
                        next
                    }
                }
            }
            State::Animating => {
                let now = FRAME_TIME.with(std::cell::Cell::get);
                let first = flags(cx, t, |f| std::mem::replace(&mut f.first_animating_frame, false));
                if first {
                    flags(cx, t, |f| f.animating_since = Some(now));
                    schedule_animation(cx, t);
                    false
                } else if has_active_animations(cx, t, now) {
                    // Анимации псевдоэлементов заказывают кадры сами.
                    schedule_animation(cx, t);
                    false
                } else if flags(cx, t, |f| f.wait_until > 0) {
                    false
                } else {
                    let root = Root::new(t);
                    event_loop::post_task(cx, TaskSource::DomManipulation, move |cx| {
                        let t = root.get(cx);
                        process_current_state(cx, t);
                        Ok(())
                    });
                    advance_to(cx, t, State::PendingDone)
                }
            }
            State::PendingDone => {
                flags(cx, t, |f| f.commit_observer = false);
                if let Some(sup) = t.delegate.get(cx) {
                    on_transition_finished(cx, sup, t);
                }
                at_microtask(cx, t, Response::Resolve, Reason::Expected, Which::Finished);
                advance_to(cx, t, State::Finished)
            }
            State::Capturing
            | State::DomCallbackRunning
            | State::Finished
            | State::Aborted
            | State::TimedOut => false,
        };
        if !next {
            break;
        }
    }
}

/// Обновление стиля и раскладки (Blink `UpdateAllLifecyclePhasesExceptPaint` внутри шагов
/// перехода): пересчёт стиля замечает несовместимый стиль корня (`Element::
/// UpdateTransitionPseudoElements`), затем шаги перехода вне кадра применяют отложенный
/// пропуск (`RunViewTransitionStepsOutsideMainFrame`).
fn lifecycle_update<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) {
    style_recalc(cx, t);
    if t.blocked_on.get(cx).is_some() {
        return;
    }
    if let Some((response, reason)) = flags(cx, t, |f| f.pending_skip) {
        skip_transition(cx, t, response, reason);
    } else if state(cx, t) == State::Animating && !post_pre_paint(cx, t) {
        skip_transition(cx, t, Response::RejectInvalidState, Reason::PostPrePaintFailed);
    }
}

/// Пересчёт стиля корня (Blink `Element::UpdateTransitionPseudoElements`).
fn style_recalc<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) {
    if !is_done(cx, t) && has_incompatible_style(cx, t) {
        skip_transition_soon(cx, t, Response::RejectInvalidState, Reason::IncompatibleStyle);
    }
}

/// Blink `RunViewTransitionStepsDuringMainFrame`.
fn steps_during_main_frame<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) {
    if t.blocked_on.get(cx).is_some() {
        return;
    }
    flags(cx, t, |f| f.in_main_lifecycle_update = true);
    if state(cx, t).runs_during_main_frame() {
        process_current_state(cx, t);
    }
    if let Some((response, reason)) = flags(cx, t, |f| f.pending_skip) {
        skip_transition(cx, t, response, reason);
    } else if !is_done(cx, t) && !post_pre_paint(cx, t) {
        skip_transition(cx, t, Response::RejectInvalidState, Reason::PostPrePaintFailed);
    }
    flags(cx, t, |f| f.in_main_lifecycle_update = false);
}

/// Blink `WillCommitCompositorFrame`: кадр с запросом захвата зафиксирован.
fn will_commit_frame<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) {
    if state(cx, t) != State::Capturing {
        return;
    }
    pause_rendering(cx, t);
    let root = Root::new(t);
    event_loop::post_task(cx, TaskSource::DomManipulation, move |cx| {
        let t = root.get(cx);
        if let Some(sup) = t.delegate.get(cx) {
            on_dom_callback_ready_to_run(cx, sup, t);
        }
        Ok(())
    });
    // Прямоугольники захвата — от компоновщика после фиксации (`NotifyCaptureFinished`).
    let root = Root::new(t);
    event_loop::post_task(cx, TaskSource::DomManipulation, move |cx| {
        let t = root.get(cx);
        notify_capture_finished(cx, t);
        Ok(())
    });
}

/// Blink `OnCaptureCommitted`.
fn on_capture_committed<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) {
    if state(cx, t) != State::Capturing {
        return;
    }
    advance_to(cx, t, State::CaptureCommitted);
    process_current_state(cx, t);
}

/// Blink `NotifyCaptureFinished` и `OnTransitionCaptured` дополнения (ранний колбэк).
fn notify_capture_finished<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) {
    let s = state(cx, t);
    if matches!(
        s,
        State::Capturing
            | State::CaptureCommitted
            | State::DomCallbackRunning
            | State::DomCallbackFinished
            | State::WaitingForCaptureRects
    ) {
        flags(cx, t, |f| f.capture_rects_received = true);
    }
    if t.delegate.get(cx).is_none() {
        return;
    }
    // `OnCaptureRectsReceived`.
    if matches!(state(cx, t), State::DomCallbackFinished | State::WaitingForCaptureRects) {
        process_current_state(cx, t);
    }
}

/// Blink `NotifyDOMCallbackFinished`.
fn notify_dom_callback_finished<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>, success: bool) {
    if is_done(cx, t) {
        return;
    }
    debug_assert_eq!(state(cx, t), State::DomCallbackRunning);
    advance_to(cx, t, State::DomCallbackFinished);
    if !success {
        skip_transition(cx, t, Response::RejectAbort, Reason::UserSkipped);
    }
    process_current_state(cx, t);
}

/// Blink `PauseRendering`: у перехода документа кадры документа (и его поддерева кадров)
/// не идут до `ResumeRendering`; таймаут — 4 s.
fn pause_rendering<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) {
    let doc = document(cx, t);
    if view(cx, doc).is_none() {
        return;
    }
    let generation = flags(cx, t, |f| {
        f.paused = true;
        f.commit_observer = false;
        f.pause_generation += 1;
        f.pause_generation
    });
    let root = Root::new(t);
    event_loop::post_delayed_task(cx, TaskSource::DomManipulation, PAUSE_TIMEOUT, move |cx| {
        let t = root.get(cx);
        // Blink `OnRenderingPausedTimeout`.
        if flags(cx, t, |f| f.paused && f.pause_generation == generation) {
            resume_rendering(cx, t);
            skip_transition(cx, t, Response::RejectTimeout, Reason::Timeout);
            advance_to(cx, t, State::TimedOut);
        }
        Ok(())
    });
}

/// Blink `ResumeRendering`.
fn resume_rendering<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) {
    let was = flags(cx, t, |f| std::mem::replace(&mut f.paused, false));
    if was && flags(cx, t, |f| f.has_document_scope) {
        schedule_animation(cx, t);
    }
}

/// Корень с боксом, к которому применима изоляция раскладки (Blink `GetLayoutObject()` и
/// `ShouldApplyLayoutContainment()`; у корня активного перехода элемента изоляцию задаёт
/// `HasLayoutContainmentForViewTransitionScope`, так что решает вид бокса: `LayoutBox` —
/// да, строчный незамещаемый, строки, секции и колонки таблицы — нет).
fn has_containable_box<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let Some(style) = crate::style::computed_style(cx, el) else { return false };
    let display = style.value("display").unwrap_or_default();
    if matches!(
        display.as_str(),
        "none"
            | "contents"
            | "table-row"
            | "table-row-group"
            | "table-header-group"
            | "table-footer-group"
            | "table-column"
            | "table-column-group"
    ) {
        return false;
    }
    if crate::resize_observer::is_inline_display(&display) && !crate::resize_observer::is_replaced(&el) {
        return false;
    }
    crate::style::element_layout(cx, el, |l, _, _, idx| l.border_box(idx).is_some()).unwrap_or(false)
}

/// Blink `UnsupportedCapture`.
fn unsupported_capture<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> bool {
    let Some(scope) = t.scope.get(cx) else { return false };
    let doc = document(cx, t);
    let connected = <Node as untra_bindings::NodeMethods<Dom>>::is_connected(scope, cx);
    if !connected || !Node::owner_document(scope, cx).is_some_and(|d| Gc::ptr_eq(d, doc)) {
        return true;
    }
    if !has_containable_box(cx, scope) {
        return true;
    }
    let Some(style) = crate::style::computed_style(cx, scope) else { return false };
    // `ComputedStyle::HasMask`: `mask-image` (и `mask-box-image-source`) не `none`.
    ["mask-image", "-webkit-mask-box-image-source"]
        .iter()
        .any(|p| style.value(p).is_some_and(|v| v != "none" && !v.is_empty()))
}

/// Blink `HasIncompatibleStyle`.
fn has_incompatible_style<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> bool {
    let Some(source) = scope_element(cx, t) else { return false };
    let Some(style) = crate::style::computed_style(cx, source) else { return false };
    let display = style.value("display").unwrap_or_default();
    if display == "contents" {
        return true;
    }
    let doc = document(cx, t);
    let element_scoped = t.scope.get(cx).is_some_and(|s| crate::document::document_element(cx, doc).is_none_or(|d| !Gc::ptr_eq(d, s)));
    if element_scoped {
        if display == "none" {
            return true;
        }
        let has_box = crate::style::element_layout(cx, source, |l, _, _, idx| l.border_box(idx).is_some()).unwrap_or(false);
        if has_box && !has_containable_box(cx, source) {
            return true;
        }
    }
    false
}

/// Имена `view-transition-name` в поддереве корня (Blink `AddTransitionElementsFromCSS` и
/// `FlattenAndVerifyElements`): у элементов с боксом; корень без своего имени — `root` (UA
/// `:root` и `:active-view-transition`); `auto`/`match-element` — уникальные. `None` — дубль.
fn collect_names<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> Option<usize> {
    let Some(root) = scope_element(cx, t) else { return Some(0) };
    if crate::style::element_layout(cx, root, |l, _, _, idx| l.border_box(idx).is_some()) != Some(true) {
        return Some(0);
    }
    let mut names: Vec<String> = Vec::new();
    let mut count = 0usize;
    let mut stack = vec![Root::new(root)];
    let mut first = true;
    while let Some(r) = stack.pop() {
        let el = r.get(cx);
        let Some(style) = crate::style::computed_style(cx, el) else { continue };
        if style.value("display").as_deref() == Some("none") {
            continue;
        }
        let name = style.value("view-transition-name").unwrap_or_default();
        let name = if first && (name.is_empty() || name == "none") { "root".to_string() } else { name };
        first = false;
        if !name.is_empty() && name != "none" {
            let has_box = crate::style::element_layout(cx, el, |l, _, _, idx| l.border_box(idx).is_some()).unwrap_or(false);
            if has_box {
                count += 1;
                if name != "auto" && name != "match-element" {
                    if names.contains(&name) {
                        return None;
                    }
                    names.push(name);
                }
            }
        }
        let mut child = el.last_child(cx);
        while let Some(c) = child {
            if c.is_element() {
                stack.push(Root::new(c));
            }
            child = c.prev_sibling(cx);
        }
    }
    Some(count)
}

/// Blink `ViewTransitionStyleTracker::Capture` (модель: имена старого состояния и размер
/// корня снимка).
fn capture<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> bool {
    let Some(n) = collect_names(cx, t) else { return false };
    let size = root_size(cx, t);
    flags(cx, t, |f| {
        f.has_names = n > 0;
        f.root_size_at_capture = size;
    });
    true
}

/// Blink `ViewTransitionStyleTracker::Start` (модель: имена нового состояния).
fn start_animation<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> bool {
    let Some(n) = collect_names(cx, t) else { return false };
    flags(cx, t, |f| f.has_names |= n > 0);
    true
}

/// Размер корня снимка документа — окно (Blink `GetSnapshotRootSize`).
fn root_size<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> Option<(u32, u32)> {
    if t.scope.get(cx).is_some() {
        return None;
    }
    let doc = document(cx, t);
    let w = view(cx, doc)?;
    Window::viewport_size(w, cx)
}

/// Blink `SnapshotRootDidChangeSize`.
fn root_changed_size<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> bool {
    let Some(at) = flags(cx, t, |f| f.root_size_at_capture) else { return false };
    root_size(cx, t).is_some_and(|now| now != at)
}

/// Blink `RunPostPrePaintSteps` (модель: корень и размер корня снимка).
fn post_pre_paint<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) -> bool {
    let Some(scope) = scope_element(cx, t) else { return false };
    let doc = document(cx, t);
    let element_scoped = crate::document::document_element(cx, doc).is_none_or(|d| !Gc::ptr_eq(d, scope));
    if element_scoped {
        return has_containable_box(cx, scope);
    }
    !root_changed_size(cx, t)
}

/// Blink `ViewTransitionStyleTracker::HasActiveAnimations` (модель: 0.25 s от первого кадра
/// анимации, если есть группы).
fn has_active_animations<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>, now: Duration) -> bool {
    flags(cx, t, |f| f.has_names && f.animating_since.is_some_and(|s| now < s + ANIMATION))
}

/// Blink `NotifyInvokeDOMChangeCallback`.
fn notify_invoke_dom_change_callback<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) {
    flags(cx, t, |f| f.pending_dom_callback = false);
    if let (Some(sup), Some(scope)) = (t.delegate.get(cx), scope_element(cx, t)) {
        remove_scoped(cx, &sup.skipped_pending, scope);
    }
    if let Some(b) = t.blocking.get(cx) {
        b.blocked_on.set(cx, None);
        t.blocking.set(cx, None);
        process_current_state(cx, b);
    }
}

// --- Скриптовая часть (Blink `DOMViewTransition`). ---

fn promise_slot(t: &ViewTransition, which: Which) -> &TracedPromise {
    match which {
        Which::Finished => &t.finished,
        Which::Ready => &t.ready,
        Which::Updated => &t.updated,
    }
}

/// Blink `DidSkipTransition`.
fn did_skip_transition<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>, response: Response, reason: Reason) {
    if context(cx, t).is_none() {
        return;
    }
    if flags(cx, t, |f| f.settled[Which::Ready as usize] == Settled::Pending) {
        at_microtask(cx, t, response, reason, Which::Ready);
    }
    match flags(cx, t, |f| f.callback_result) {
        CallbackResult::NotInvoked => {
            // Blink `NotifySkippedTransitionDOMCallbackScheduled`.
            flags(cx, t, |f| f.pending_dom_callback = true);
            if let (Some(sup), Some(scope)) = (t.delegate.get(cx), scope_element(cx, t)) {
                remove_scoped(cx, &sup.skipped_pending, scope);
                sup.skipped_pending.push(cx, t);
            }
            // Blink: `TaskType::kMiscPlatformAPI`.
            let root = Root::new(t);
            event_loop::post_task(cx, TaskSource::DomManipulation, move |cx| {
                let t = root.get(cx);
                invoke_dom_change_callback(cx, t);
                Ok(())
            });
        }
        CallbackResult::Succeeded => at_microtask(cx, t, Response::Resolve, Reason::Expected, Which::Finished),
        CallbackResult::Running | CallbackResult::Failed => {}
    }
}

/// Blink `AtMicrotask`.
fn at_microtask<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>, response: Response, reason: Reason, which: Which) {
    if context(cx, t).is_none() {
        return;
    }
    let root = Root::new(t);
    event_loop::queue_native_microtask(cx, move |cx| {
        let t = root.get(cx);
        handle_promise(cx, t, response, reason, which);
        Ok(())
    });
}

/// Исключение `DOMException` в мире окна.
fn dom_exception<'s>(cx: &mut Scope<'s, '_>, name: &'static str, message: String) -> JsValue<'s> {
    let e = crate::exception::DomException::new(cx, name.to_string(), message, None);
    untra_js::to_js(cx, e).into()
}

/// Blink `HandlePromise`.
fn handle_promise<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>, response: Response, reason: Reason, which: Which) {
    let Some(window) = context(cx, t) else { return };
    if flags(cx, t, |f| f.settled[which as usize] != Settled::Pending) {
        return;
    }
    let Some(p) = promise_slot(&t, which).get(cx) else { return };
    let (name, prefix) = match response {
        Response::Resolve => {
            flags(cx, t, |f| f.settled[which as usize] = Settled::Resolved);
            let undefined = JsValue::undefined(cx);
            let _ = p.resolve(cx, undefined);
            return;
        }
        Response::RejectAbort => ("AbortError", "Transition was skipped. "),
        Response::RejectInvalidState => ("InvalidStateError", "Transition was aborted because of invalid state. "),
        Response::RejectTimeout => ("TimeoutError", "Transition was aborted because of timeout in DOM update. "),
    };
    flags(cx, t, |f| f.settled[which as usize] = Settled::Rejected);
    let message = format!("{prefix}{}", reason.text()).trim().to_string();
    let global = untra_js::to_js(cx, window);
    let value = untra_js::with_context_of(cx, global, |cx| dom_exception(cx, name, message));
    if let Some(value) = value {
        let _ = p.reject(cx, value);
    }
}

/// `PromiseProperty::ResolveWithUndefined`/`Reject` сразу.
fn settle_now<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>, which: Which, value: Option<JsValue<'s>>) {
    if flags(cx, t, |f| f.settled[which as usize] != Settled::Pending) {
        return;
    }
    let Some(p) = promise_slot(&t, which).get(cx) else { return };
    match value {
        None => {
            flags(cx, t, |f| f.settled[which as usize] = Settled::Resolved);
            let undefined = JsValue::undefined(cx);
            let _ = p.resolve(cx, undefined);
        }
        Some(v) => {
            flags(cx, t, |f| f.settled[which as usize] = Settled::Rejected);
            let _ = p.reject(cx, v);
        }
    }
}

/// Blink `DOMViewTransition::InvokeDOMChangeCallback`.
fn invoke_dom_change_callback<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ViewTransition>) {
    debug_assert_eq!(flags(cx, t, |f| f.callback_result), CallbackResult::NotInvoked);
    let Some(window) = context(cx, t) else {
        notify_invoke_dom_change_callback(cx, t);
        return;
    };
    flags(cx, t, |f| f.callback_result = CallbackResult::Running);
    let callback = t.callback.get(cx).and_then(|v| v.as_function());
    // Мир колбэка (`CallbackRelevantScriptState`), без колбэка — главный мир окна.
    let detached = callback.is_some_and(|f| JsValue::from(f).as_object().is_some_and(|o| o.creation_context_detached(cx)));
    if detached {
        handle_promise(cx, t, Response::RejectAbort, Reason::ContextDestroyed, Which::Updated);
        handle_promise(cx, t, Response::RejectAbort, Reason::ContextDestroyed, Which::Finished);
        notify_invoke_dom_change_callback(cx, t);
        return;
    }
    let global = untra_js::to_js(cx, window);
    let result = match callback {
        Some(f) => {
            let undefined = JsValue::undefined(cx);
            // WebIDL «invoke» с исходом `Promise<undefined>` (Blink `CallbackInvokeHelper`):
            // исключение — отклонённый промис.
            match f.call(cx, undefined, &[]) {
                Ok(v) => ScriptPromise::resolved(cx, v),
                Err(e) => ScriptPromise::rejected(cx, e),
            }
        }
        None => untra_js::with_context_of(cx, global, |cx| {
            let undefined = JsValue::undefined(cx);
            ScriptPromise::resolved(cx, undefined)
        })
        .flatten(),
    };
    if let Some(result) = result {
        let data: JsValue<'s> = untra_js::to_js(cx, t).into();
        let _ = result.then(cx, on_callback_fulfilled, on_callback_rejected, data);
    }
    notify_invoke_dom_change_callback(cx, t);
}

fn reaction_target<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Option<Gc<'s, ViewTransition>> {
    a.data().downcast::<ViewTransition>(cx)
}

/// Blink `DOMChangeFinishedCallback` → `NotifyDOMCallbackFinished`.
fn on_callback_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(t) = reaction_target(cx, a) {
        settle_now(cx, t, Which::Updated, None);
        if is_done(cx, t) {
            settle_now(cx, t, Which::Finished, None);
        }
        flags(cx, t, |f| f.callback_result = CallbackResult::Succeeded);
        notify_dom_callback_finished(cx, t, true);
    }
    Ok(JsValue::undefined(cx))
}

/// Blink `DOMChangeRejectedCallback` → `NotifyDOMCallbackRejected`.
fn on_callback_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(t) = reaction_target(cx, a) {
        let value = a.get(0);
        settle_now(cx, t, Which::Updated, Some(value));
        if !is_done(cx, t) {
            settle_now(cx, t, Which::Ready, Some(value));
        }
        settle_now(cx, t, Which::Finished, Some(value));
        flags(cx, t, |f| f.callback_result = CallbackResult::Failed);
        notify_dom_callback_finished(cx, t, false);
    }
    Ok(JsValue::undefined(cx))
}

impl ViewTransitionTypeSet {
    /// Blink `AddInternal` (инвалидация `:active-view-transition-type` — в `SPEC.md`).
    fn add_internal(&self, cx: &mut Scope<'_, '_>, ty: String) {
        self.types.with(cx, |v| {
            if !v.contains(&ty) {
                v.push(ty);
            }
        });
    }
}

impl ViewTransitionTypeSetMethods<Dom> for ViewTransitionTypeSet {
    fn add<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String) -> Fallible<()> {
        this.add_internal(cx, key);
        Ok(())
    }

    /// Blink `size` (`types_.size()`).
    fn size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.types.with(cx, |v| v.len() as u32)
    }

    /// Blink `hasForBinding`.
    fn has<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> bool {
        this.types.with(cx, |v| v.contains(&value))
    }

    /// Blink `deleteForBinding` (позиции итераторов — долг в `SPEC.md`).
    fn delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> bool {
        this.types.with(cx, |v| match v.iter().position(|t| *t == value) {
            Some(i) => {
                v.remove(i);
                true
            }
            None => false,
        })
    }

    /// Blink `clearForBinding` (`types_.clear()`; позиции итераторов не меняются).
    fn clear<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.types.with(cx, Vec::clear);
    }

    /// Blink `ViewTransitionTypeIterationSource::FetchNextItem`: строка по индексу.
    fn iter_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<String> {
        this.types.with(cx, |v| v.get(index as usize).cloned())
    }
}

/// Промис геттера без `PromiseProperty` (контекста при создании не было).
fn detached_promise<'s>(cx: &mut Scope<'s, '_>, which: Which) -> Fallible<JsPromise<'s>> {
    let p = JsPromise::new(cx).ok_or(untra_js::Error::Thrown)?;
    if which == Which::Finished {
        let undefined = JsValue::undefined(cx);
        let _ = p.resolve(cx, undefined);
    } else {
        let e = dom_exception(cx, "AbortError", "Transition was skipped".to_string());
        let _ = p.reject(cx, e);
    }
    Ok(p)
}

fn promise_getter<'s>(this: Gc<'s, ViewTransition>, cx: &mut Scope<'s, '_>, which: Which) -> Fallible<JsPromise<'s>> {
    match promise_slot(&this, which).get(cx) {
        Some(p) if flags(cx, this, |f| f.has_promises) => Ok(p),
        _ => detached_promise(cx, which),
    }
}

impl ViewTransitionMethods<Dom> for ViewTransition {
    /// Blink `DOMViewTransition::skipTransition`.
    fn skip_transition<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        skip_transition(cx, this, Response::RejectAbort, Reason::UserSkipped);
    }
    fn finished<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        promise_getter(this, cx, Which::Finished)
    }
    fn ready<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        promise_getter(this, cx, Which::Ready)
    }
    fn update_callback_done<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        promise_getter(this, cx, Which::Updated)
    }
    fn types<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, ViewTransitionTypeSet> {
        this.types.get(cx).expect("типы перехода")
    }
    /// Blink `transitionRoot` — `ViewTransition::Scope()`.
    fn transition_root<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        scope_element(cx, this)
    }
}

// --- Шаги «update the rendering» (`rendering.rs`). ---

/// Документ окна приостановил отрисовку переходом документа (Blink `ScopedPauseRendering`):
/// кадры окна и его поддерева кадров не идут.
fn paused_window<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let doc = w.document(cx);
    let Some(t) = active_for_document(cx, doc) else { return false };
    flags(cx, t, |f| f.paused && f.has_document_scope)
}

/// Убирает из документов кадра окна с приостановленной отрисовкой и их потомков.
pub(crate) fn drop_paused<'s>(cx: &mut Scope<'s, '_>, docs: Gc<'s, crate::rendering::WindowBag>) {
    let mut i = 0;
    while let Some(w) = docs.v.get(cx, i) {
        let mut cur = Some(w);
        let mut paused = false;
        while let Some(c) = cur {
            if paused_window(cx, c) {
                paused = true;
                break;
            }
            cur = c.parent_window(cx);
        }
        if paused {
            docs.v.remove(cx, i);
        } else {
            i += 1;
        }
    }
}

/// Шаги переходов кадра (Blink `LocalFrameView::RunViewTransitionSteps` при обновлении
/// жизненного цикла кадра): пересчёт стиля корня, затем `RunViewTransitionStepsDuringMainFrame`.
pub(crate) fn run_steps<'s>(cx: &mut Scope<'s, '_>, docs: Gc<'s, crate::rendering::WindowBag>, frame_time: Duration) {
    FRAME_TIME.with(|f| f.set(frame_time));
    for i in 0..docs.v.len(cx) {
        let Some(w) = docs.v.get(cx, i) else { continue };
        if w.is_closed(cx) {
            continue;
        }
        let doc = w.document(cx);
        let Some(sup) = supplement(cx, doc) else { continue };
        let all = transitions(cx, sup);
        for j in 0..all.v.len(cx) {
            let t = all.v.get(cx, j).expect("переход");
            style_recalc(cx, t);
            steps_during_main_frame(cx, t);
        }
    }
}

/// Фиксация кадра (Blink `ChromeClientImpl::WillCommitCompositorFrame`).
pub(crate) fn will_commit<'s>(cx: &mut Scope<'s, '_>, docs: Gc<'s, crate::rendering::WindowBag>) {
    for i in 0..docs.v.len(cx) {
        let Some(w) = docs.v.get(cx, i) else { continue };
        if w.is_closed(cx) {
            continue;
        }
        let doc = w.document(cx);
        let Some(sup) = supplement(cx, doc) else { continue };
        let all = transitions(cx, sup);
        for j in 0..all.v.len(cx) {
            let t = all.v.get(cx, j).expect("переход");
            if flags(cx, t, |f| f.commit_observer) {
                will_commit_frame(cx, t);
            }
        }
    }
}

/// Снятие контекста окна (Blink `ViewTransition::ContextDestroyed`): переходы документа окна
/// пропускаются без промисов.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let doc = w.document(cx);
    let Some(sup) = supplement(cx, doc) else { return };
    let all = transitions(cx, sup);
    for j in 0..sup.skipped_pending.len(cx) {
        if let Some(t) = sup.skipped_pending.get(cx, j) {
            all.v.push(cx, t);
        }
    }
    for j in 0..all.v.len(cx) {
        let t = all.v.get(cx, j).expect("переход");
        if t.context.get(cx).is_some_and(|c| Gc::ptr_eq(c, w)) {
            t.context.set(cx, None);
            skip_transition(cx, t, Response::RejectAbort, Reason::ContextDestroyed);
        }
    }
}

/// Элемент перехода: `documentElement` у документа (Blink `StartViewTransitionForElement`).
pub(crate) fn transition_element<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>) -> Fallible<Gc<'s, Node>> {
    if !this.is_element() {
        // Blink возвращает `null` без `documentElement`; генератор не даёт `null_ret` вместе с
        // `overloads` (долг в `SPEC.md`).
        return crate::document::document_element(cx, this)
            .ok_or_else(|| node::dom_err("InvalidStateError", "The document has no document element."));
    }
    Ok(this)
}

/// `startViewTransition` (три перегрузки) и `activeViewTransition` для `Document` и `Element`
/// (Blink `ViewTransitionSupplement` и `ScopedViewTransition`).
macro_rules! view_transition_methods {
    ($active:path) => {
        fn start_view_transition<'s>(
            this: untra_js::Gc<'s, Self>,
            cx: &mut untra_js::Scope<'s, '_>,
        ) -> untra_js::Fallible<untra_js::Gc<'s, crate::ViewTransition>> {
            let el = crate::view_transition::transition_element(cx, this)?;
            Ok(crate::view_transition::start(cx, el, None, None))
        }
        fn start_view_transition_2<'s>(
            this: untra_js::Gc<'s, Self>,
            cx: &mut untra_js::Scope<'s, '_>,
            update: untra_js::JsFunction<'s>,
        ) -> untra_js::Fallible<untra_js::Gc<'s, crate::ViewTransition>> {
            let el = crate::view_transition::transition_element(cx, this)?;
            Ok(crate::view_transition::start(cx, el, Some(update), None))
        }
        fn start_view_transition_3<'s>(
            this: untra_js::Gc<'s, Self>,
            cx: &mut untra_js::Scope<'s, '_>,
            opts: untra_bindings::ViewTransitionOptions<'s>,
        ) -> untra_js::Fallible<untra_js::Gc<'s, crate::ViewTransition>> {
            let el = crate::view_transition::transition_element(cx, this)?;
            Ok(crate::view_transition::start_with_options(cx, el, opts))
        }
        fn active_view_transition<'s>(
            this: untra_js::Gc<'s, Self>,
            cx: &mut untra_js::Scope<'s, '_>,
        ) -> Option<untra_js::Gc<'s, crate::ViewTransition>> {
            $active(cx, this)
        }
    };
}
pub(crate) use view_transition_methods;
