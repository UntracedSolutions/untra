// Copyright 2021 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/navigation_api/
//   navigation_api.cc, navigate_event.cc, navigation_api_method_tracker.cc,
//   navigation_history_entry.cc, navigation_transition.cc, navigation_destination.h,
//   navigation_activation.cc, navigation_current_entry_change_event.cc (порядок шагов
//   `navigate`, фиксация перехваченной навигации, обещания методов, тексты ошибок).

//! HTML §7.2.3 «Navigation API» (Blink `core/navigation_api`): `window.navigation`, его записи
//! (`NavigationHistoryEntry` — по записям [`History`]), событие `navigate` перед навигациями
//! окна (к фрагменту, `pushState`/`replaceState`, обход истории, загрузка документа,
//! перезагрузка) с `intercept()`, `currententrychange`, `dispose`, `navigatesuccess`,
//! `navigateerror`, обещания `navigate()`/`reload()`/`traverseTo()` и `transition`.
//!
//! Записи и события выключены (Blink `HasEntriesAndEventsDisabled`) у снятого кадра, у
//! документа с непрозрачным происхождением и у начального пустого документа кадра.

use crate::abort::{self, AbortSignal};
use crate::events::{self, Event, EventKind, Listeners, Target};
use crate::history::{self, Handling, History};
use crate::node::Node;
use crate::{Dom, Window, address};
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventInit, EventMethods, EventTargetMethods,
    NavigateEventInit, NavigateEventMethods, NavigationActivationMethods, NavigationCurrentEntryChangeEventInit,
    NavigationCurrentEntryChangeEventMethods, NavigationDestinationMethods, NavigationFocusReset,
    NavigationHistoryBehavior, NavigationHistoryEntryMethods, NavigationInterceptOptions, NavigationMethods,
    NavigationNavigateOptions, NavigationOptions, NavigationPrecommitControllerMethods, NavigationReloadOptions,
    NavigationResult,
    NavigationScrollBehavior, NavigationTransitionMethods, NavigationType, NavigationUpdateCurrentEntryOptions,
};
use untra_js::{
    AnyGc, Args, Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsPromise, JsValue, Member, MemberVec, Scope,
    ScriptPromise, Serialized, Trace, TracedPromise, TracedRef, Wrappable, WrapperSlot,
};
use untra_url::Url;

/// Вид навигации (`NavigationType`; Blink `WebFrameLoadType`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavType {
    Push,
    Replace,
    Reload,
    Traverse,
}

impl From<Handling> for NavType {
    fn from(h: Handling) -> Self {
        match h {
            Handling::Push => NavType::Push,
            Handling::Replace => NavType::Replace,
        }
    }
}

impl NavType {
    fn idl(self) -> NavigationType {
        match self {
            NavType::Push => NavigationType::Push,
            NavType::Replace => NavigationType::Replace,
            NavType::Reload => NavigationType::Reload,
            NavType::Traverse => NavigationType::Traverse,
        }
    }
}

/// Blink `NavigateEventType`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EventType {
    Fragment,
    HistoryApi,
    CrossDocument,
}

/// Исход [`dispatch_navigate`] (Blink `NavigationApi::DispatchResult`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Dispatch {
    /// Навигация идёт как обычно.
    Continue,
    /// Отменена: дальше ничего.
    Abort,
    /// Перехвачена: запись уже зафиксирована `intercept()`.
    Intercept,
}

/// Причина отказа обхода к ключу (Blink `TraverseCancelledReason`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cancel {
    NotFound,
    AbortedBeforeCommit,
}

/// Параметры `navigate` (Blink `NavigateEventDispatchParams`).
#[derive(Clone)]
pub(crate) struct Params {
    pub(crate) url: Url,
    pub(crate) event_type: EventType,
    pub(crate) nav_type: NavType,
    /// Состояние `pushState`/`replaceState` (классическое).
    pub(crate) state_object: Option<Serialized>,
    /// Ключ записи назначения обхода.
    pub(crate) destination_key: Option<String>,
    /// Состояние API навигации записи назначения обхода.
    pub(crate) destination_state: Option<Serialized>,
    /// Blink `UserNavigationInvolvement::kActivation`: навигация по доверенному событию.
    pub(crate) user_initiated: bool,
    /// Значение атрибута `download` ссылки: навигация — загрузка (`downloadRequest`).
    pub(crate) download_request: Option<String>,
}

impl Params {
    pub(crate) fn new(url: Url, event_type: EventType, nav_type: NavType) -> Self {
        Params {
            url,
            event_type,
            nav_type,
            state_object: None,
            destination_key: None,
            destination_state: None,
            user_initiated: false,
            download_request: None,
        }
    }
}

/// Значение JS между задачами (обработчики `intercept()`, их промисы).
#[derive(Trace)]
struct Slot {
    v: TracedRef,
}

/// Blink `NavigationApiMethodTracker`: обещания вызова `navigate()`/`reload()`/`traverseTo()`.
#[derive(Trace)]
struct Tracker {
    /// Ключ записи обхода (`None` — не обход).
    #[no_trace]
    key: Option<Box<str>>,
    #[no_trace]
    state: GcCell<Option<Serialized>>,
    info: TracedRef,
    committed: TracedPromise,
    finished: TracedPromise,
    committed_to: Member<NavigationHistoryEntry>,
}

impl Tracker {
    fn new<'s>(
        cx: &mut Scope<'s, '_>,
        info: Option<JsValue<'s>>,
        key: Option<&str>,
        state: Option<Serialized>,
    ) -> Fallible<Gc<'s, Tracker>> {
        let committed = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let finished = JsPromise::new(cx).ok_or(Error::Thrown)?;
        // Отклонение `finished` не сообщается (см. Blink: слушают `navigateerror` и `committed`).
        finished.promise(cx).mark_handled();
        let t = Gc::new(
            cx,
            Tracker {
                key: key.map(Into::into),
                state: GcCell::new(state),
                info: TracedRef::empty(),
                committed: TracedPromise::empty(),
                finished: TracedPromise::empty(),
                committed_to: Member::empty(),
            },
        );
        let info = info.unwrap_or_else(|| JsValue::undefined(cx));
        t.info.set(cx, Some(info));
        t.committed.set(cx, Some(committed));
        t.finished.set(cx, Some(finished));
        Ok(t)
    }

    fn result<'s>(&self, cx: &mut Scope<'s, '_>) -> NavigationResult<'s> {
        let c = self.committed.get(cx).map(|p| p.promise(cx).object());
        let f = self.finished.get(cx).map(|p| p.promise(cx).object());
        NavigationResult { committed: c, finished: f }
    }

    /// Blink `NotifyAboutTheCommittedToEntry`.
    fn notify_committed<'s>(&self, cx: &mut Scope<'s, '_>, entry: Gc<'s, NavigationHistoryEntry>, t: NavType) {
        self.committed_to.set(cx, Some(entry));
        if t != NavType::Traverse {
            let s = self.state.with(cx, Option::take);
            NavigationHistoryEntry::set_and_save_state(entry, cx, s);
        }
        if let Some(p) = self.committed.get(cx) {
            resolve_with_entry(cx, p, entry);
        }
    }

    fn resolve_finished(&self, cx: &mut Scope<'_, '_>) {
        let (Some(p), Some(e)) = (self.finished.get(cx), self.committed_to.get(cx)) else { return };
        resolve_with_entry(cx, p, e);
    }

    /// Исполненный `committed` значение не берёт: клон для чужого мира — код страницы (Blink
    /// `PrepareToResolveOrReject` — до преобразования значения).
    fn reject_finished<'s>(&self, cx: &mut Scope<'s, '_>, value: JsValue<'s>) {
        if self.committed_to.get(cx).is_none()
            && let Some(p) = self.committed.get(cx)
        {
            reject_in_realm(cx, p, value);
        }
        if let Some(p) = self.finished.get(cx) {
            reject_in_realm(cx, p, value);
        }
        self.state.set(cx, None);
    }
}

/// `window.navigation` (Blink `NavigationApi`).
#[derive(Trace)]
pub struct Navigation {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    window: Member<Window>,
    history: Member<History>,
    entries: MemberVec<NavigationHistoryEntry>,
    /// Выбывшие при последней сверке с историей ([`sync`]) — ждут `dispose`.
    disposed: MemberVec<NavigationHistoryEntry>,
    /// Номер текущей записи; `-1` — записей нет.
    #[no_trace]
    current: GcCell<i64>,
    ongoing_event: Member<Event>,
    ongoing_tracker: Member<Tracker>,
    upcoming_non_traverse: Member<Tracker>,
    upcoming_traverse: MemberVec<Tracker>,
    transition: Member<NavigationTransition>,
    activation: Member<NavigationActivation>,
}

impl Wrappable for Navigation {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Navigation"
    }
}

/// `navigation` окна `w`.
pub(crate) fn of<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, Navigation> {
    let h = Window::history(w, cx);
    h.navigation.get(cx).expect("navigation создаётся с History")
}

/// `navigation` новой истории окна (Blink `InitializeForNewWindow`): записи — по истории,
/// `activation.entry` — текущая.
pub(crate) fn attach<'s>(cx: &mut Scope<'s, '_>, h: Gc<'s, History>, w: Gc<'s, Window>) {
    let activation = Gc::new(
        cx,
        NavigationActivation { wrapper: WrapperSlot::new(), entry: Member::empty(), from: Member::empty() },
    );
    let n = Gc::new(
        cx,
        Navigation {
            wrapper: WrapperSlot::new(),
            listeners: MemberVec::new(),
            window: Member::empty(),
            history: Member::empty(),
            entries: MemberVec::new(),
            disposed: MemberVec::new(),
            current: GcCell::new(-1),
            ongoing_event: Member::empty(),
            ongoing_tracker: Member::empty(),
            upcoming_non_traverse: Member::empty(),
            upcoming_traverse: MemberVec::new(),
            transition: Member::empty(),
            activation: Member::empty(),
        },
    );
    n.window.set(cx, Some(w));
    n.history.set(cx, Some(h));
    n.activation.set(cx, Some(activation));
    h.navigation.set(cx, Some(n));
    initialize(cx, n);
}

/// Документ кадра сменился в том же окне: записи прежнего документа отсоединены, новые — по
/// истории (Blink: окно переиспользуется, `InitializeForNewWindow`).
pub(crate) fn document_replaced<'s>(cx: &mut Scope<'s, '_>, h: Gc<'s, History>) {
    let Some(n) = h.navigation.get(cx) else { return };
    n.ongoing_event.set(cx, None);
    n.ongoing_tracker.set(cx, None);
    n.upcoming_non_traverse.set(cx, None);
    clear(cx, &n.upcoming_traverse);
    n.transition.set(cx, None);
    while let Some(e) = n.entries.get(cx, 0) {
        e.detached.set(cx, true);
        n.entries.remove(cx, 0);
    }
    n.current.set(cx, -1);
    initialize(cx, n);
}

fn clear<T: Trace + 'static>(cx: &mut Scope<'_, '_>, v: &MemberVec<T>) {
    while !v.is_empty(cx) {
        let last = v.len(cx) - 1;
        v.remove(cx, last);
    }
}

fn initialize<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Navigation>) {
    if disabled(cx, n) {
        return;
    }
    sync(cx, n);
    let a = n.activation.get(cx).expect("activation");
    let cur = current_entry(cx, n);
    a.entry.set(cx, cur);
    a.from.set(cx, None);
}

impl Navigation {
    fn window<'s>(&self, cx: &Scope<'s, '_>) -> Gc<'s, Window> {
        self.window.get(cx).expect("у Navigation есть окно")
    }
    fn history<'s>(&self, cx: &Scope<'s, '_>) -> Gc<'s, History> {
        self.history.get(cx).expect("у Navigation есть история")
    }
}

/// Blink `HasEntriesAndEventsDisabled`: снятый кадр, начальный пустой документ кадра,
/// непрозрачное происхождение (`sandbox` без `allow-same-origin`, `data:`, `about:blank`
/// верхнего уровня без создателя).
fn disabled<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Navigation>) -> bool {
    let w = n.window(cx);
    if w.is_closed(cx) || w.opaque(cx).is_some() {
        return true;
    }
    if w.frames_state(cx).is_some_and(|f| f.initial.get(cx)) {
        return true;
    }
    let url = w.kurl(cx);
    url.protocol() != "file" && address::document_origin(&url) == "null"
}

/// Записи по истории: объект записи с тем же ключом и номером остаётся, остальные — новые.
/// Объекты, которых больше нет (Blink: «disposed»), — в `n.disposed`.
fn sync<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Navigation>) {
    let h = n.history(cx);
    let (views, index) = History::views(h, cx);
    let old: Vec<_> = (0..n.entries.len(cx)).filter_map(|i| n.entries.get(cx, i)).collect();
    let mut fresh = Vec::with_capacity(views.len());
    for v in views {
        let found = old.iter().copied().find(|e| e.key == v.key && e.id == v.id);
        let e = match found {
            Some(e) => e,
            None => NavigationHistoryEntry::new(cx, n, &v),
        };
        fresh.push(e);
    }
    clear(cx, &n.disposed);
    for o in old.into_iter().filter(|o| !fresh.iter().any(|f| Gc::ptr_eq(*f, *o))) {
        n.disposed.push(cx, o);
    }
    clear(cx, &n.entries);
    for e in fresh {
        n.entries.push(cx, e);
    }
    n.current.set(cx, index as i64);
}

fn current_entry<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Navigation>) -> Option<Gc<'s, NavigationHistoryEntry>> {
    if disabled(cx, n) {
        return None;
    }
    let i = usize::try_from(n.current.get(cx)).ok()?;
    n.entries.get(cx, i)
}

fn index_of_key(cx: &mut Scope<'_, '_>, n: Gc<'_, Navigation>, key: &str) -> Option<usize> {
    (0..n.entries.len(cx)).find(|&i| n.entries.get(cx, i).is_some_and(|e| &*e.key == key))
}

fn entry_by_key<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Navigation>, key: &str) -> Option<Gc<'s, NavigationHistoryEntry>> {
    let i = index_of_key(cx, n, key)?;
    n.entries.get(cx, i)
}

/// Blink `NavigationApi::UpdateForNavigation`: после смены записи истории — записи,
/// `committed`, `currententrychange`, обработчики `intercept()`, `dispose`, ожидание обработчиков.
pub(crate) fn update_for_navigation<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, t: NavType) {
    let h = Window::history(w, cx);
    let Some(n) = h.navigation.get(cx) else { return };
    if disabled(cx, n) {
        return;
    }
    let old_current = current_entry(cx, n);
    sync(cx, n);
    let disposed: Vec<_> = (0..n.disposed.len(cx)).filter_map(|i| n.disposed.get(cx, i)).collect();
    clear(cx, &n.disposed);
    let Some(cur) = current_entry(cx, n) else { return };
    if let Some(tr) = n.ongoing_tracker.get(cx) {
        tr.notify_committed(cx, cur, t);
    }
    if let Some(tr) = n.transition.get(cx)
        && let Some(p) = tr.committed.get(cx)
    {
        tr.is_committed.set(cx, true);
        let u = JsValue::undefined(cx);
        let _ = p.resolve(cx, u);
    }
    let ongoing = n.ongoing_event.get(cx);
    // Blink `V8RunMicrotasksScope` (navigation_api.cc): реакции `committed` и микрозадачи
    // слушателей `currententrychange`/`dispose` — после обработчиков `intercept()`.
    untra_js::event_loop::microtasks_scope(cx, |cx| {
        if let Some(from) = old_current {
            let e = Event::new(cx, EventKind::NavigationCurrentEntryChange, "currententrychange".into(), &plain_init(false), true);
            let d = NavData::new(cx, w);
            d.nav_type.set(cx, Some(t));
            d.from.set(cx, Some(from));
            e.nav.set(cx, Some(d));
            events::dispatch(cx, Target::Nav(n), e, None);
        }
        if let Some(ev) = ongoing {
            in_main_world(cx, w, |cx| finalize_handlers(cx, ev));
        }
        for d in disposed {
            let e = events::simple_event(cx, "dispose", false, false);
            events::dispatch(cx, Target::NavEntry(d), e, None);
        }
        if let Some(ev) = ongoing
            && !w.is_closed(cx)
        {
            in_main_world(cx, w, |cx| react(cx, ev));
        }
    });
}

fn plain_init(cancelable: bool) -> EventInit {
    EventInit { bubbles: false, cancelable, composed: false }
}

/// DOMException значением JS (`undefined`, если исполнение прервано).
fn dom_exception<'s>(cx: &mut Scope<'s, '_>, name: &'static str, message: &str) -> JsValue<'s> {
    Error::Dom { name, message: message.to_owned() }.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx))
}

/// `f` в главном мире окна (Blink `ToScriptStateForMainWorld`); его контекста нет — в текущем.
fn in_main_world<'s, 'i, R>(cx: &mut Scope<'s, 'i>, w: Gc<'s, Window>, f: impl FnOnce(&mut Scope<'s, 'i>) -> R) -> R {
    let mut f = Some(f);
    match untra_js::with_main_world_of(cx, w, |cx| f.take().expect("один вызов")(cx)) {
        Some(r) => r,
        None => f.take().expect("не вызвана")(cx),
    }
}

/// Исполняет обещание записью — обёрткой его realm (Blink `ScriptPromiseResolver::Resolve`
/// входит в свой `ScriptState`). Контекст снят — ничего.
fn resolve_with_entry<'s>(cx: &mut Scope<'s, '_>, p: JsPromise<'s>, e: Gc<'s, NavigationHistoryEntry>) {
    let o = p.object(cx);
    untra_js::with_context_of(cx, o, |cx| {
        let v = untra_js::to_js(cx, e).into();
        let _ = p.resolve(cx, v);
    });
}

/// Отклоняет обещание значением его realm: причина чужого мира — клон. Контекст снят — ничего.
fn reject_in_realm<'s>(cx: &mut Scope<'s, '_>, p: JsPromise<'s>, value: JsValue<'s>) {
    let o = p.object(cx);
    untra_js::with_context_of(cx, o, |cx| {
        let v = events::world_safe_value(cx, value);
        let _ = p.reject(cx, v);
    });
}

/// Blink `NavigationApi::DispatchNavigateEvent` без элемента-источника.
pub(crate) fn dispatch_navigate<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, p: Params) -> Dispatch {
    dispatch_navigate_from(cx, w, p, None)
}

/// Blink `NavigationApi::DispatchNavigateEvent`; `source` — элемент, начавший навигацию
/// (`sourceElement`: ссылка).
pub(crate) fn dispatch_navigate_from<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    p: Params,
    source: Option<Gc<'s, Node>>,
) -> Dispatch {
    let h = Window::history(w, cx);
    let Some(n) = h.navigation.get(cx) else { return Dispatch::Continue };
    if disabled(cx, n) {
        return Dispatch::Continue;
    }
    in_main_world(cx, w, |cx| dispatch_in_main_world(cx, w, h, n, p, source))
}

fn dispatch_in_main_world<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    h: Gc<'s, History>,
    n: Gc<'s, Navigation>,
    p: Params,
    source: Option<Gc<'s, Node>>,
) -> Dispatch {
    while n.ongoing_event.get(cx).is_some() {
        abort_ongoing(cx, n);
    }
    if w.is_closed(cx) {
        return Dispatch::Abort;
    }
    let key = p.destination_key.clone();
    let traverse = p.nav_type == NavType::Traverse;
    if traverse
        && p.event_type == EventType::Fragment
        && key.as_deref().is_none_or(|k| index_of_key(cx, n, k).is_none())
    {
        traverse_cancelled(cx, w, key.as_deref().unwrap_or_default(), Cancel::AbortedBeforeCommit);
        return Dispatch::Abort;
    }
    promote_upcoming(cx, n, key.as_deref());

    let tracker = n.ongoing_tracker.get(cx);
    let destination_state = if key.is_some() {
        p.destination_state.clone()
    } else if let Some(t) = tracker {
        t.state.with(cx, |s| s.clone())
    } else if p.nav_type == NavType::Reload {
        History::current_view(h, cx).nav_state
    } else {
        None
    };
    let destination_entry = if traverse { key.as_deref().and_then(|k| entry_by_key(cx, n, k)) } else { None };
    let destination = NavigationDestination::new(cx, &p, destination_state, destination_entry);

    let main_frame = w.parent_window(cx).is_none();
    let cancelable = !traverse || (p.event_type != EventType::CrossDocument && main_frame);
    let cur_url = w.kurl(cx);
    let can_intercept =
        history::can_rewrite(&cur_url, &p.url) && (p.event_type != EventType::CrossDocument || !traverse);
    let hash_change =
        p.event_type == EventType::Fragment && p.url != cur_url && address::equal_except_fragment(&p.url, &cur_url);

    let signal = abort::new_signal(cx);
    let e = Event::new(cx, EventKind::Navigate, "navigate".into(), &plain_init(cancelable), true);
    let d = NavData::new(cx, w);
    d.nav_type.set(cx, Some(p.nav_type));
    d.destination.set(cx, Some(destination));
    d.signal.set(cx, Some(signal));
    d.controller.set(cx, true);
    d.flags.with(cx, |f| {
        f.can_intercept = can_intercept;
        f.hash_change = hash_change;
        f.user_initiated = p.user_initiated;
    });
    d.source_element.set(cx, source);
    d.download_request.set(cx, p.download_request.clone());
    let info = tracker.and_then(|t| t.info.get(cx)).unwrap_or_else(|| JsValue::undefined(cx));
    d.info.set(cx, Some(info));
    d.params.set(cx, Some(p.clone()));
    e.nav.set(cx, Some(d));
    n.ongoing_event.set(cx, Some(e));

    events::dispatch(cx, Target::Nav(n), e, None);

    if e.canceled(cx) {
        if !abort::aborted(cx, signal) {
            abort_ongoing(cx, n);
        }
        return Dispatch::Abort;
    }
    if d.intercept.get(cx) != Intercept::None {
        let from = current_entry(cx, n);
        let tr = NavigationTransition::new(cx, p.nav_type, from, destination);
        n.transition.set(cx, tr);
        maybe_commit_immediately(cx, e, d);
        return Dispatch::Intercept;
    }
    Dispatch::Continue
}

/// Blink `NavigateEvent::MaybeCommitImmediately`: без `precommitHandler` — фиксация сразу,
/// иначе обработчики до фиксации (`this` — событие, аргумент — контроллер), фиксация — когда
/// исполнятся все их промисы; отклонение — `ReactDone` с неудачей.
fn maybe_commit_immediately<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, Event>, d: Gc<'s, NavData>) {
    let handlers: Vec<_> = (0..d.precommit.len(cx)).filter_map(|i| d.precommit.get(cx, i)).collect();
    if handlers.is_empty() {
        commit_now(cx, d);
        return;
    }
    clear(cx, &d.precommit);
    let controller = Gc::new(cx, NavigationPrecommitController { wrapper: WrapperSlot::new(), event: Member::empty() });
    controller.event.set(cx, Some(e));
    let mut promises = Vec::new();
    for s in handlers {
        let Some(f) = s.v.get(cx).and_then(|v| v.as_function()) else { continue };
        let this = untra_js::to_js(cx, e).into();
        let arg = untra_js::to_js(cx, controller).into();
        promises.extend(invoke_promise(cx, f, this, &[arg]));
    }
    d.pre_waiting.set(cx, promises.len());
    let data: JsValue<'s> = untra_js::to_js(cx, e).into();
    if promises.is_empty() {
        untra_js::event_loop::queue_microtask_fn(cx, pre_all_fulfilled, data);
        return;
    }
    for p in promises {
        let _ = p.then(cx, pre_one_fulfilled, pre_one_rejected, data);
    }
}

/// Вызов обработчика с типом результата `Promise<undefined>` (WebIDL «invoke a callback
/// function»): значение — промис, исключение — отклонённый промис.
fn invoke_promise<'s>(
    cx: &mut Scope<'s, '_>,
    f: JsFunction<'s>,
    this: JsValue<'s>,
    args: &[JsValue<'s>],
) -> Option<ScriptPromise<'s>> {
    let r = f.call(cx, this, args);
    let settle = |cx: &mut Scope<'s, '_>| match r {
        Ok(v) => ScriptPromise::resolved(cx, v),
        Err(x) => ScriptPromise::rejected(cx, x),
    };
    // Промис — в realm обработчика (Blink `CallbackInvokeHelper::Call`). Обработчик снял свой
    // фрейм — в текущем: исход не теряется, а сам промис странице не виден.
    match untra_js::with_context_of(cx, f.into(), settle) {
        Some(p) => p,
        None => settle(cx),
    }
}

fn pre_all_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((_, d)) = event_of(cx, a)
        && !d.pre_settled.get(cx)
    {
        d.pre_settled.set(cx, true);
        commit_now(cx, d);
    }
    Ok(JsValue::undefined(cx))
}

fn pre_one_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((_, d)) = event_of(cx, a) {
        let left = d.pre_waiting.get(cx).saturating_sub(1);
        d.pre_waiting.set(cx, left);
        if left == 0 {
            return pre_all_fulfilled(cx, a);
        }
    }
    Ok(JsValue::undefined(cx))
}

fn pre_one_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((e, d)) = event_of(cx, a)
        && !d.pre_settled.get(cx)
    {
        d.pre_settled.set(cx, true);
        let reason = a.get(0);
        react_done(cx, e, false, reason);
    }
    Ok(JsValue::undefined(cx))
}

/// Blink `PromoteUpcomingNavigationToOngoing`.
fn promote_upcoming<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Navigation>, key: Option<&str>) {
    match key {
        Some(k) => {
            let found = (0..n.upcoming_traverse.len(cx))
                .find(|&i| n.upcoming_traverse.get(cx, i).is_some_and(|t| t.key.as_deref() == Some(k)));
            if let Some(i) = found {
                let t = n.upcoming_traverse.get(cx, i);
                n.ongoing_tracker.set(cx, t);
                n.upcoming_traverse.remove(cx, i);
            }
        }
        None => {
            let t = n.upcoming_non_traverse.get(cx);
            n.ongoing_tracker.set(cx, t);
            n.upcoming_non_traverse.set(cx, None);
        }
    }
}

/// Blink `NavigationApi::TraverseCancelled`: обещания обхода к `key` отклоняются.
pub(crate) fn traverse_cancelled<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, key: &str, reason: Cancel) {
    let h = Window::history(w, cx);
    let Some(n) = h.navigation.get(cx) else { return };
    let Some(i) = (0..n.upcoming_traverse.len(cx))
        .find(|&i| n.upcoming_traverse.get(cx, i).is_some_and(|t| t.key.as_deref() == Some(key)))
    else {
        return;
    };
    let t = n.upcoming_traverse.get(cx, i).expect("найден");
    let ex = in_main_world(cx, w, |cx| match reason {
        Cancel::NotFound => dom_exception(cx, "InvalidStateError", "Invalid key"),
        Cancel::AbortedBeforeCommit => dom_exception(cx, "AbortError", "Navigation was aborted"),
    });
    t.reject_finished(cx, ex);
    n.upcoming_traverse.remove(cx, i);
}

/// Blink `AbortOngoingNavigation`.
fn abort_ongoing<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Navigation>) {
    let Some(e) = n.ongoing_event.get(cx) else { return };
    let error = dom_exception(cx, "AbortError", "Navigation was aborted");
    abort_event(cx, e, error);
}

/// Blink `NavigateEvent::Abort`.
fn abort_event<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, Event>, error: JsValue<'s>) {
    let Some(d) = e.nav.get(cx) else { return };
    if Event::event_phase(e, cx) != 0 {
        Event::prevent_default(e, cx);
    }
    let w = d.window(cx);
    let n = of(cx, w);
    let previous = n.ongoing_event.get(cx);
    if let Some(s) = d.signal.get(cx) {
        abort::signal_abort(cx, s, Some(error));
    }
    let same = match (n.ongoing_event.get(cx), previous) {
        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
        (a, b) => a.is_none() && b.is_none(),
    };
    if same {
        n.ongoing_event.set(cx, None);
    }
    did_abort(cx, n, error);
}

/// Blink `NavigationApi::DidAbort`: обещания отклонены, `navigateerror`, `transition.finished`.
fn did_abort<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Navigation>, error: JsValue<'s>) {
    if let Some(t) = n.ongoing_tracker.get(cx) {
        t.reject_finished(cx, error);
        n.ongoing_tracker.set(cx, None);
    }
    let w = n.window(cx);
    // Blink `ErrorEvent::Create` по сообщению V8 (`v8::Exception::CreateMessage`): текст
    // «Uncaught » + строка значения, место — документ (у исключения платформы нет кадра скрипта).
    let report = events::ErrorReport {
        message: format!("Uncaught {}", error.to_string_lossy(cx)),
        filename: w.kurl(cx).as_str().to_owned(),
        lineno: 0,
        colno: 0,
        error,
    };
    let ev = in_main_world(cx, w, |cx| events::error_event(cx, &report));
    ev.set_type(cx, "navigateerror".into());
    events::dispatch(cx, Target::Nav(n), ev, None);
    if let Some(tr) = n.transition.get(cx) {
        tr.reject_finished(cx, error);
        n.transition.set(cx, None);
    }
}

/// Blink `NavigationApi::DidFinishOngoingNavigation`.
fn did_finish<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Navigation>) {
    if let Some(t) = n.ongoing_tracker.get(cx) {
        t.resolve_finished(cx);
        n.ongoing_tracker.set(cx, None);
    }
    let e = events::simple_event(cx, "navigatesuccess", false, false);
    events::dispatch(cx, Target::Nav(n), e, None);
    if let Some(tr) = n.transition.get(cx) {
        if let Some(p) = tr.finished.get(cx) {
            let u = JsValue::undefined(cx);
            let _ = p.resolve(cx, u);
        }
        n.transition.set(cx, None);
    }
}

/// Blink `NavigateEvent::CommitNow`: запись перехваченной навигации.
fn commit_now<'s>(cx: &mut Scope<'s, '_>, d: Gc<'s, NavData>) {
    if d.signal.get(cx).is_some_and(|s| abort::aborted(cx, s)) {
        return;
    }
    d.intercept.set(cx, Intercept::Committed);
    let Some(p) = d.params.with(cx, |p| p.clone()) else { return };
    let w = d.window(cx);
    let n = of(cx, w);
    let nav_type = d.nav_type.get(cx).unwrap_or(p.nav_type);
    let fire_popstate =
        p.event_type == EventType::Fragment && (n.ongoing_tracker.get(cx).is_none() || nav_type == NavType::Traverse);
    let h = n.history(cx);
    History::commit_intercepted(h, cx, &p, fire_popstate);
}

/// Blink `FinalizeNavigationActionPromisesList`: обработчики `intercept()` по порядку, `this` —
/// событие; исход — промис (исключение — отклонённый).
fn finalize_handlers<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, Event>) {
    let Some(d) = e.nav.get(cx) else { return };
    let handlers: Vec<_> = (0..d.handlers.len(cx)).filter_map(|i| d.handlers.get(cx, i)).collect();
    clear(cx, &d.handlers);
    for s in handlers {
        let Some(f) = s.v.get(cx).and_then(|v| v.as_function()) else { continue };
        let this = untra_js::to_js(cx, e).into();
        let Some(p) = invoke_promise(cx, f, this, &[]) else { continue };
        let slot = Gc::new(cx, Slot { v: TracedRef::empty() });
        slot.v.set(cx, Some(p.into()));
        d.promises.push(cx, slot);
    }
}

/// Blink `NavigateEvent::React`: ожидание всех промисов обработчиков (WebIDL «wait for all»).
fn react<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, Event>) {
    let Some(d) = e.nav.get(cx) else { return };
    let promises: Vec<_> = (0..d.promises.len(cx))
        .filter_map(|i| d.promises.get(cx, i))
        .filter_map(|s| s.v.get(cx).and_then(|v| v.as_promise()))
        .collect();
    clear(cx, &d.promises);
    d.waiting.set(cx, promises.len());
    let data: JsValue<'s> = untra_js::to_js(cx, e).into();
    if promises.is_empty() {
        untra_js::event_loop::queue_microtask_fn(cx, all_fulfilled, data);
        return;
    }
    for p in promises {
        let _ = p.then(cx, one_fulfilled, one_rejected, data);
    }
}

fn event_of<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Option<(Gc<'s, Event>, Gc<'s, NavData>)> {
    let e = a.data().downcast::<Event>(cx)?;
    let d = e.nav.get(cx)?;
    Some((e, d))
}

fn all_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((e, d)) = event_of(cx, a)
        && !d.settled.get(cx)
    {
        d.settled.set(cx, true);
        let u = JsValue::undefined(cx);
        react_done(cx, e, true, u);
    }
    Ok(JsValue::undefined(cx))
}

fn one_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((_, d)) = event_of(cx, a) {
        let left = d.waiting.get(cx).saturating_sub(1);
        d.waiting.set(cx, left);
        if left == 0 {
            return all_fulfilled(cx, a);
        }
    }
    Ok(JsValue::undefined(cx))
}

fn one_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some((e, d)) = event_of(cx, a)
        && !d.settled.get(cx)
    {
        d.settled.set(cx, true);
        let reason = a.get(0);
        react_done(cx, e, false, reason);
    }
    Ok(JsValue::undefined(cx))
}

/// Blink `NavigateEvent::ReactDone`.
fn react_done<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, Event>, did_fulfill: bool, value: JsValue<'s>) {
    let Some(d) = e.nav.get(cx) else { return };
    let w = d.window(cx);
    if w.is_closed(cx) {
        return;
    }
    if d.signal.get(cx).is_some_and(|s| abort::aborted(cx, s)) {
        return;
    }
    let n = of(cx, w);
    n.ongoing_event.set(cx, None);
    let state = d.intercept.get(cx);
    if matches!(state, Intercept::Committed | Intercept::Scrolled) {
        reset_focus(cx, d);
        if did_fulfill {
            potentially_scroll(cx, d);
        }
        d.intercept.set(cx, Intercept::Finished);
    }
    if did_fulfill {
        did_finish(cx, n);
    } else {
        abort_event(cx, e, value);
    }
}

/// Blink `PotentiallyResetTheFocus`: фокус не менялся после `intercept()` и сброс не `manual` —
/// фокус снимается (делегата автофокуса нет).
fn reset_focus<'s>(cx: &mut Scope<'s, '_>, d: Gc<'s, NavData>) {
    let w = d.window(cx);
    let doc = w.document(cx);
    let now = crate::focus::active_element(cx, doc);
    let before = d.focus_before.get(cx);
    let changed = match (now, before) {
        (Some(a), Some(b)) => !Gc::ptr_eq(a, b),
        (None, None) => false,
        _ => true,
    };
    if changed || d.focus_manual.get(cx) == Some(true) {
        return;
    }
    if let Some(el) = now {
        crate::focus::blur(cx, el);
    }
}

/// Blink `PotentiallyProcessScrollBehavior`.
fn potentially_scroll<'s>(cx: &mut Scope<'s, '_>, d: Gc<'s, NavData>) {
    if d.intercept.get(cx) == Intercept::Scrolled || d.scroll_manual.get(cx) == Some(true) {
        return;
    }
    process_scroll(cx, d);
}

/// Blink `ProcessScrollBehavior`: к фрагменту URL назначения, без него — в начало.
fn process_scroll<'s>(cx: &mut Scope<'s, '_>, d: Gc<'s, NavData>) {
    d.intercept.set(cx, Intercept::Scrolled);
    let w = d.window(cx);
    let has_fragment = d.params.with(cx, |p| p.as_ref().is_some_and(|p| p.url.has_fragment_identifier()));
    if has_fragment {
        crate::document::process_fragment(cx, w, true, true);
    } else {
        crate::node_geometry::scroll_window_to(cx, w, Some(0.0), Some(0.0));
    }
}

/// Состояние перехвата (Blink `NavigateEvent::InterceptState`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Intercept {
    None,
    Intercepted,
    Committed,
    Scrolled,
    Finished,
}

#[derive(Clone, Copy, Default)]
struct Flags {
    can_intercept: bool,
    user_initiated: bool,
    hash_change: bool,
    has_ua_visual_transition: bool,
}

/// Данные `NavigateEvent` и `NavigationCurrentEntryChangeEvent` ([`Event::nav`]).
#[derive(Trace)]
pub(crate) struct NavData {
    window: Member<Window>,
    #[no_trace]
    nav_type: GcCell<Option<NavType>>,
    destination: Member<NavigationDestination>,
    from: Member<NavigationHistoryEntry>,
    signal: Member<AbortSignal>,
    /// Сигнал — свой (событие платформы, Blink `controller_`).
    #[no_trace]
    controller: GcCell<bool>,
    form_data: Member<untra_web::FormData>,
    #[no_trace]
    download_request: GcCell<Option<String>>,
    info: TracedRef,
    source_element: Member<Node>,
    #[no_trace]
    flags: GcCell<Flags>,
    #[no_trace]
    params: GcCell<Option<Params>>,
    #[no_trace]
    intercept: GcCell<Intercept>,
    #[no_trace]
    focus_manual: GcCell<Option<bool>>,
    #[no_trace]
    scroll_manual: GcCell<Option<bool>>,
    focus_before: Member<Node>,
    handlers: MemberVec<Slot>,
    promises: MemberVec<Slot>,
    #[no_trace]
    waiting: GcCell<usize>,
    #[no_trace]
    settled: GcCell<bool>,
    /// Обработчики `precommitHandler` (Blink `navigation_action_precommit_handlers_list_`).
    precommit: MemberVec<Slot>,
    #[no_trace]
    pre_waiting: GcCell<usize>,
    #[no_trace]
    pre_settled: GcCell<bool>,
}

impl NavData {
    fn new<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, NavData> {
        let d = Gc::new(
            cx,
            NavData {
                window: Member::empty(),
                nav_type: GcCell::new(None),
                destination: Member::empty(),
                from: Member::empty(),
                signal: Member::empty(),
                controller: GcCell::new(false),
                form_data: Member::empty(),
                download_request: GcCell::new(None),
                info: TracedRef::empty(),
                source_element: Member::empty(),
                flags: GcCell::new(Flags::default()),
                params: GcCell::new(None),
                intercept: GcCell::new(Intercept::None),
                focus_manual: GcCell::new(None),
                scroll_manual: GcCell::new(None),
                focus_before: Member::empty(),
                handlers: MemberVec::new(),
                promises: MemberVec::new(),
                waiting: GcCell::new(0),
                settled: GcCell::new(false),
                precommit: MemberVec::new(),
                pre_waiting: GcCell::new(0),
                pre_settled: GcCell::new(false),
            },
        );
        d.window.set(cx, Some(w));
        d
    }

    fn window<'s>(&self, cx: &Scope<'s, '_>) -> Gc<'s, Window> {
        self.window.get(cx).expect("у события навигации есть окно")
    }
}

/// Окно события, созданного скриптом (Blink `ExecutionContext` конструктора).
fn constructor_window<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Window>> {
    crate::node::current_window(cx).ok_or_else(|| Error::Type("Illegal constructor".into()))
}

fn nav_data<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, Event>) -> Option<Gc<'s, NavData>> {
    e.nav.get(cx)
}

/// Blink `NavigateEvent::PerformSharedChecks`.
fn shared_checks<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, Event>, d: Gc<'s, NavData>, name: &str) -> Fallible<()> {
    if d.window(cx).is_closed(cx) {
        return Err(Error::Dom {
            name: "InvalidStateError",
            message: format!("{name}() may not be called in a detached window."),
        });
    }
    if !Event::is_trusted(e, cx) {
        return Err(Error::Dom { name: "SecurityError", message: format!("{name}() may only be called on a trusted event.") });
    }
    if Event::default_prevented(e, cx) {
        return Err(Error::Dom {
            name: "InvalidStateError",
            message: format!("{name}() may not be called if the event has been canceled."),
        });
    }
    Ok(())
}

impl NavigateEventMethods<Dom> for Event {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, type_: String, init: NavigateEventInit<'s, Dom>) -> Fallible<Gc<'s, Self>> {
        let w = constructor_window(cx)?;
        let e = Event::new(cx, EventKind::Navigate, type_, &init.base, false);
        let d = NavData::new(cx, w);
        let t = match init.navigation_type {
            NavigationType::Push => NavType::Push,
            NavigationType::Replace => NavType::Replace,
            NavigationType::Reload => NavType::Reload,
            NavigationType::Traverse => NavType::Traverse,
        };
        d.nav_type.set(cx, Some(t));
        d.destination.set(cx, Some(init.destination));
        let signal = init.signal.downcast::<AbortSignal>().ok_or_else(|| Error::Type("Illegal signal".into()))?;
        d.signal.set(cx, Some(signal));
        d.form_data.set(cx, init.form_data);
        d.download_request.set(cx, init.download_request);
        let info = init.info.unwrap_or_else(|| JsValue::undefined(cx));
        d.info.set(cx, Some(info));
        d.source_element.set(cx, init.source_element);
        d.flags.set(
            cx,
            Flags {
                can_intercept: init.can_intercept,
                user_initiated: init.user_initiated,
                hash_change: init.hash_change,
                has_ua_visual_transition: init.has_ua_visual_transition,
            },
        );
        e.nav.set(cx, Some(d));
        Ok(e)
    }
    fn navigation_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> NavigationType {
        nav_data(cx, this).and_then(|d| d.nav_type.get(cx)).unwrap_or(NavType::Push).idl()
    }
    fn destination<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NavigationDestination> {
        let d = nav_data(cx, this).expect("данные NavigateEvent");
        d.destination.get(cx).expect("destination")
    }
    fn can_intercept<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        nav_data(cx, this).is_some_and(|d| d.flags.get(cx).can_intercept)
    }
    fn user_initiated<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        nav_data(cx, this).is_some_and(|d| d.flags.get(cx).user_initiated)
    }
    fn hash_change<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        nav_data(cx, this).is_some_and(|d| d.flags.get(cx).hash_change)
    }
    fn signal<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> AnyGc<'s> {
        let d = nav_data(cx, this).expect("данные NavigateEvent");
        d.signal.get(cx).expect("signal").into()
    }
    fn form_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, untra_web::FormData>> {
        nav_data(cx, this).and_then(|d| d.form_data.get(cx))
    }
    fn download_request<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
        nav_data(cx, this).and_then(|d| d.download_request.with(cx, |s| s.clone()))
    }
    fn info<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        match nav_data(cx, this).and_then(|d| d.info.get(cx)) {
            Some(v) => events::world_safe_value(cx, v),
            None => JsValue::undefined(cx),
        }
    }
    fn has_ua_visual_transition<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        nav_data(cx, this).is_some_and(|d| d.flags.get(cx).has_ua_visual_transition)
    }
    fn source_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        nav_data(cx, this).and_then(|d| d.source_element.get(cx))
    }
    /// Blink `NavigateEvent::intercept`.
    fn intercept<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: NavigationInterceptOptions<'s>) -> Fallible<()> {
        let d = nav_data(cx, this).expect("данные NavigateEvent");
        shared_checks(cx, this, d, "intercept")?;
        let w = d.window(cx);
        if !d.flags.get(cx).can_intercept {
            let url = d.params.with(cx, |p| p.as_ref().map(|p| p.url.as_str().to_owned())).unwrap_or_default();
            let cur = w.kurl(cx);
            return Err(Error::Dom {
                name: "SecurityError",
                message: format!(
                    "A navigation with URL '{url}' cannot be intercepted by in a window with origin '{}' and URL '{}'.",
                    address::document_origin(&cur),
                    cur.as_str()
                ),
            });
        }
        if Event::event_phase(this, cx) == 0 {
            return Err(Error::Dom {
                name: "InvalidStateError",
                message: "intercept() may only be called while the navigate event is being dispatched.".into(),
            });
        }
        if let Some(h) = options.precommit_handler {
            if !Event::cancelable(this, cx) {
                // Текст Blink — без пробела между «the» и «navigate».
                return Err(Error::Dom {
                    name: "InvalidStateError",
                    message: "intercept() may only be called with a precommitHandler when thenavigate event is cancelable."
                        .into(),
                });
            }
            let slot = Gc::new(cx, Slot { v: TracedRef::empty() });
            slot.v.set(cx, Some(h.into()));
            d.precommit.push(cx, slot);
        }
        if d.intercept.get(cx) == Intercept::None {
            // Blink `AddFocusedElementChangeObserver`: смена фокуса после первого `intercept()`.
            let doc = w.document(cx);
            let f = crate::focus::active_element(cx, doc);
            d.focus_before.set(cx, f);
        }
        if let Some(r) = options.focus_reset {
            d.focus_manual.set(cx, Some(r == NavigationFocusReset::Manual));
        }
        if let Some(s) = options.scroll {
            d.scroll_manual.set(cx, Some(s == NavigationScrollBehavior::Manual));
        }
        d.intercept.set(cx, Intercept::Intercepted);
        if let Some(h) = options.handler {
            let slot = Gc::new(cx, Slot { v: TracedRef::empty() });
            slot.v.set(cx, Some(h.into()));
            d.handlers.push(cx, slot);
        }
        Ok(())
    }
    /// Blink `NavigateEvent::scroll`.
    fn scroll<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        let d = nav_data(cx, this).expect("данные NavigateEvent");
        shared_checks(cx, this, d, "scroll")?;
        let msg = match d.intercept.get(cx) {
            Intercept::Finished => "scroll() may not be called after transition completes",
            Intercept::Scrolled => "scroll() already called",
            Intercept::None => "intercept() must be called before scroll()",
            Intercept::Intercepted => "scroll() may not be called before commit.",
            Intercept::Committed => {
                process_scroll(cx, d);
                return Ok(());
            }
        };
        Err(Error::Dom { name: "InvalidStateError", message: msg.into() })
    }
}

/// `NavigationPrecommitController` (Blink `NavigationPrecommitController`): аргумент
/// `precommitHandler`, действует на своё событие `navigate`.
#[derive(Trace)]
pub struct NavigationPrecommitController {
    wrapper: WrapperSlot,
    event: Member<Event>,
}

impl Wrappable for NavigationPrecommitController {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "NavigationPrecommitController"
    }
}

impl NavigationPrecommitControllerMethods<Dom> for NavigationPrecommitController {
    /// Blink `NavigateEvent::Redirect`.
    fn redirect<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        url: String,
        options: NavigationNavigateOptions<'s>,
    ) -> Fallible<()> {
        let e = this.event.get(cx).expect("событие контроллера");
        let d = nav_data(cx, e).expect("данные NavigateEvent");
        shared_checks(cx, e, d, "redirect")?;
        if d.intercept.get(cx) != Intercept::Intercepted {
            return Err(Error::Dom { name: "InvalidStateError", message: "navigation has already committed.".into() });
        }
        if !matches!(d.nav_type.get(cx), Some(NavType::Push | NavType::Replace)) {
            return Err(Error::Dom {
                name: "InvalidStateError",
                message: "redirect() may only be used on push and replace navigations.".into(),
            });
        }
        let w = d.window(cx);
        let base = Window::base_url(w, cx);
        let url = Url::join(&base, &url);
        if !url.is_valid() {
            return Err(Error::Dom { name: "SyntaxError", message: format!("Invalid URL '{}'.", url.as_str()) });
        }
        let cur = w.kurl(cx);
        if !history::can_rewrite(&cur, &url) {
            return Err(Error::Dom {
                name: "SecurityError",
                message: format!(
                    "Cannot redirect to '{}' in a document with origin '{}' and URL '{}'.",
                    url.as_str(),
                    address::document_origin(&cur),
                    cur.as_str()
                ),
            });
        }
        if let Some(v) = options.state {
            let s = Serialized::serialize(cx, v, true)?;
            if let Some(dest) = d.destination.get(cx) {
                dest.state.set(cx, Some(s.clone()));
            }
            if let Some(t) = of(cx, w).ongoing_tracker.get(cx) {
                t.state.set(cx, Some(s));
            }
        }
        let t = match options.history {
            NavigationHistoryBehavior::Push => Some(NavType::Push),
            NavigationHistoryBehavior::Replace => Some(NavType::Replace),
            _ => None,
        };
        d.params.with(cx, |p| {
            if let Some(p) = p {
                p.url = url;
                if let Some(t) = t {
                    p.nav_type = t;
                }
            }
        });
        if let Some(t) = t {
            d.nav_type.set(cx, Some(t));
        }
        if let Some(i) = options.base.info {
            d.info.set(cx, Some(i));
        }
        Ok(())
    }
    /// Blink `NavigateEvent::AddHandlerDuringPrecommit`.
    fn add_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, handler: JsFunction<'s>) -> Fallible<()> {
        let e = this.event.get(cx).expect("событие контроллера");
        let d = nav_data(cx, e).expect("данные NavigateEvent");
        shared_checks(cx, e, d, "addHandler")?;
        if d.intercept.get(cx) != Intercept::Intercepted {
            return Err(Error::Dom { name: "InvalidStateError", message: "navigation has already committed.".into() });
        }
        let slot = Gc::new(cx, Slot { v: TracedRef::empty() });
        slot.v.set(cx, Some(handler.into()));
        d.handlers.push(cx, slot);
        Ok(())
    }
}

impl NavigationCurrentEntryChangeEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: NavigationCurrentEntryChangeEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let w = constructor_window(cx)?;
        let e = Event::new(cx, EventKind::NavigationCurrentEntryChange, type_, &init.base, false);
        let d = NavData::new(cx, w);
        let t = init.navigation_type.map(|t| match t {
            NavigationType::Push => NavType::Push,
            NavigationType::Replace => NavType::Replace,
            NavigationType::Reload => NavType::Reload,
            NavigationType::Traverse => NavType::Traverse,
        });
        d.nav_type.set(cx, t);
        d.from.set(cx, Some(init.from));
        e.nav.set(cx, Some(d));
        Ok(e)
    }
    fn navigation_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<NavigationType> {
        nav_data(cx, this).and_then(|d| d.nav_type.get(cx)).map(NavType::idl)
    }
    fn from<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NavigationHistoryEntry> {
        let d = nav_data(cx, this).expect("данные NavigationCurrentEntryChangeEvent");
        d.from.get(cx).expect("from")
    }
}

/// `NavigationHistoryEntry` (Blink `NavigationHistoryEntry`).
#[derive(Trace)]
pub struct NavigationHistoryEntry {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    navigation: Member<Navigation>,
    #[no_trace]
    key: Box<str>,
    #[no_trace]
    id: Box<str>,
    #[no_trace]
    url: Box<str>,
    #[no_trace]
    state: GcCell<Option<Serialized>>,
    /// Документ записи ушёл (Blink: `DomWindow()` нет).
    #[no_trace]
    detached: GcCell<bool>,
}

impl Wrappable for NavigationHistoryEntry {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "NavigationHistoryEntry"
    }
}

impl NavigationHistoryEntry {
    fn new<'s>(
        cx: &mut Scope<'s, '_>,
        n: Gc<'s, Navigation>,
        v: &history::EntryView,
    ) -> Gc<'s, NavigationHistoryEntry> {
        let e = Gc::new(
            cx,
            NavigationHistoryEntry {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                navigation: Member::empty(),
                key: v.key.clone(),
                id: v.id.clone(),
                url: v.url.clone(),
                state: GcCell::new(v.nav_state.clone()),
                detached: GcCell::new(false),
            },
        );
        e.navigation.set(cx, Some(n));
        e
    }

    /// Blink `SetAndSaveState`: у текущей записи — и в записи истории.
    fn set_and_save_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, s: Option<Serialized>) {
        this.state.set(cx, s.clone());
        let Some(n) = this.navigation.get(cx) else { return };
        if current_entry(cx, n).is_some_and(|c| Gc::ptr_eq(c, this)) {
            let h = n.history(cx);
            History::set_nav_state(h, cx, s);
        }
    }
}

impl NavigationHistoryEntryMethods<Dom> for NavigationHistoryEntry {
    fn key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        if this.detached.get(cx) { String::new() } else { this.key.to_string() }
    }
    fn id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        if this.detached.get(cx) { String::new() } else { this.id.to_string() }
    }
    fn url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
        if this.detached.get(cx) {
            return Some(String::new());
        }
        (!this.url.is_empty()).then(|| this.url.to_string())
    }
    /// Blink `GetIndexFor`: место в записях `navigation`, иначе `-1`.
    fn index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i64 {
        if this.detached.get(cx) {
            return -1;
        }
        let Some(n) = this.navigation.get(cx) else { return -1 };
        match index_of_key(cx, n, &this.key) {
            Some(i) if n.entries.get(cx, i).is_some_and(|e| Gc::ptr_eq(e, this)) => i as i64,
            _ => -1,
        }
    }
    /// Записи — только этого документа (истории других документов нет).
    fn same_document<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        !this.detached.get(cx)
    }
    fn get_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        if this.detached.get(cx) {
            return JsValue::undefined(cx);
        }
        match this.state.with(cx, |s| s.clone()) {
            Some(s) => s.deserialize(cx),
            None => JsValue::undefined(cx),
        }
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

/// `NavigationDestination` (Blink `NavigationDestination`).
#[derive(Trace)]
pub struct NavigationDestination {
    wrapper: WrapperSlot,
    #[no_trace]
    url: Box<str>,
    #[no_trace]
    same_document: bool,
    #[no_trace]
    state: GcCell<Option<Serialized>>,
    entry: Member<NavigationHistoryEntry>,
}

impl Wrappable for NavigationDestination {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "NavigationDestination"
    }
}

impl NavigationDestination {
    fn new<'s>(
        cx: &mut Scope<'s, '_>,
        p: &Params,
        state: Option<Serialized>,
        entry: Option<Gc<'s, NavigationHistoryEntry>>,
    ) -> Gc<'s, NavigationDestination> {
        let d = Gc::new(
            cx,
            NavigationDestination {
                wrapper: WrapperSlot::new(),
                url: p.url.as_str().into(),
                same_document: p.event_type != EventType::CrossDocument,
                state: GcCell::new(state),
                entry: Member::empty(),
            },
        );
        d.entry.set(cx, entry);
        d
    }
}

impl NavigationDestinationMethods<Dom> for NavigationDestination {
    fn key<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.entry.get(cx).map(|e| NavigationHistoryEntry::key(e, cx)).unwrap_or_default()
    }
    fn id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.entry.get(cx).map(|e| NavigationHistoryEntry::id(e, cx)).unwrap_or_default()
    }
    fn url<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.url.to_string()
    }
    fn index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i64 {
        this.entry.get(cx).map_or(-1, |e| NavigationHistoryEntry::index(e, cx))
    }
    fn same_document<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.same_document
    }
    fn get_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        match this.state.with(cx, |s| s.clone()) {
            Some(s) => s.deserialize(cx),
            None => JsValue::undefined(cx),
        }
    }
}

/// `NavigationTransition` (Blink `NavigationTransition`).
#[derive(Trace)]
pub struct NavigationTransition {
    wrapper: WrapperSlot,
    #[no_trace]
    nav_type: NavType,
    from: Member<NavigationHistoryEntry>,
    to: Member<NavigationDestination>,
    committed: TracedPromise,
    finished: TracedPromise,
    /// `committed` исполнен.
    #[no_trace]
    is_committed: GcCell<bool>,
}

impl Wrappable for NavigationTransition {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "NavigationTransition"
    }
}

impl NavigationTransition {
    fn new<'s>(
        cx: &mut Scope<'s, '_>,
        nav_type: NavType,
        from: Option<Gc<'s, NavigationHistoryEntry>>,
        to: Gc<'s, NavigationDestination>,
    ) -> Option<Gc<'s, NavigationTransition>> {
        let committed = JsPromise::new(cx)?;
        let finished = JsPromise::new(cx)?;
        finished.promise(cx).mark_handled();
        let t = Gc::new(
            cx,
            NavigationTransition {
                wrapper: WrapperSlot::new(),
                nav_type,
                from: Member::empty(),
                to: Member::empty(),
                committed: TracedPromise::empty(),
                finished: TracedPromise::empty(),
                is_committed: GcCell::new(false),
            },
        );
        t.from.set(cx, from);
        t.to.set(cx, Some(to));
        t.committed.set(cx, Some(committed));
        t.finished.set(cx, Some(finished));
        Some(t)
    }

    /// Blink `RejectFinishedPromise`: `committed` — только ждущий.
    fn reject_finished<'s>(&self, cx: &mut Scope<'s, '_>, value: JsValue<'s>) {
        if !self.is_committed.get(cx)
            && let Some(p) = self.committed.get(cx)
        {
            reject_in_realm(cx, p, value);
        }
        if let Some(p) = self.finished.get(cx) {
            reject_in_realm(cx, p, value);
        }
    }
}

impl NavigationTransitionMethods<Dom> for NavigationTransition {
    fn navigation_type<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> NavigationType {
        this.nav_type.idl()
    }
    fn from<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NavigationHistoryEntry> {
        this.from.get(cx).expect("from перехода")
    }
    fn to<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NavigationDestination> {
        this.to.get(cx).expect("to перехода")
    }
    fn committed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        this.committed.get(cx).ok_or(Error::Thrown)
    }
    fn finished<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        this.finished.get(cx).ok_or(Error::Thrown)
    }
}

/// `NavigationActivation` (Blink `NavigationActivation`): запись документа при загрузке.
/// Предыдущей записи (другого документа) нет; вид — всегда `push`: вид загрузки окна
/// (`NavigationInfo::kind`) здесь не учитывается.
#[derive(Trace)]
pub struct NavigationActivation {
    wrapper: WrapperSlot,
    entry: Member<NavigationHistoryEntry>,
    from: Member<NavigationHistoryEntry>,
}

impl Wrappable for NavigationActivation {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "NavigationActivation"
    }
}

impl NavigationActivationMethods<Dom> for NavigationActivation {
    fn entry<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, NavigationHistoryEntry>> {
        this.entry.get(cx)
    }
    fn from<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, NavigationHistoryEntry>> {
        this.from.get(cx)
    }
    fn navigation_type<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> NavigationType {
        NavigationType::Push
    }
}

/// Blink `EarlyErrorResult`: оба промиса отклонены одним значением.
fn early_error<'s>(cx: &mut Scope<'s, '_>, value: JsValue<'s>) -> NavigationResult<'s> {
    let c = ScriptPromise::rejected(cx, value).map(ScriptPromise::object);
    let f = ScriptPromise::rejected(cx, value).map(ScriptPromise::object);
    NavigationResult { committed: c, finished: f }
}

fn early_dom_error<'s>(cx: &mut Scope<'s, '_>, name: &'static str, message: &str) -> NavigationResult<'s> {
    let v = dom_exception(cx, name, message);
    early_error(cx, v)
}

/// Blink `EarlySuccessResult`.
fn early_success<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, NavigationHistoryEntry>) -> NavigationResult<'s> {
    let v: JsValue<'s> = untra_js::to_js(cx, e).into();
    let c = ScriptPromise::resolved(cx, v).map(ScriptPromise::object);
    let f = ScriptPromise::resolved(cx, v).map(ScriptPromise::object);
    NavigationResult { committed: c, finished: f }
}

/// Сериализация состояния (`kForStorage`); исключение — отклонение обоих промисов.
fn serialize_state<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> Result<Serialized, NavigationResult<'s>> {
    Serialized::serialize(cx, v, true).map_err(|e| {
        let x = e.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
        early_error(cx, x)
    })
}

/// Blink `PerformSharedNavigationChecks`.
fn shared_navigation_checks<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Navigation>, method: &str) -> Option<NavigationResult<'s>> {
    let w = n.window(cx);
    if w.is_closed(cx) {
        return Some(early_dom_error(cx, "InvalidStateError", &format!("{method} cannot be called when the Window is detached.")));
    }
    if w.page_dismissal(cx) {
        return Some(early_dom_error(
            cx,
            "InvalidStateError",
            &format!("{method} cannot be called during unload or beforeunload."),
        ));
    }
    None
}

/// Как навигация не через `traverseTo` начинается после проверок.
enum Start {
    Navigate(Url, Handling),
    Reload,
}

/// Промисы не созданы (выполнение скрипта прерывается): словарь без членов — его уже некому
/// прочесть.
fn terminated<'s>() -> NavigationResult<'s> {
    NavigationResult { committed: None, finished: None }
}

/// Blink `PerformNonTraverseNavigation`.
fn perform_non_traverse<'s>(
    cx: &mut Scope<'s, '_>,
    n: Gc<'s, Navigation>,
    state: Option<Serialized>,
    info: Option<JsValue<'s>>,
    start: Start,
) -> NavigationResult<'s> {
    let method = match start {
        Start::Reload => "reload()",
        Start::Navigate(..) => "navigate()",
    };
    if let Some(r) = shared_navigation_checks(cx, n, method) {
        return r;
    }
    let Ok(tracker) = Tracker::new(cx, info, None, state) else { return terminated() };
    // Записи и события выключены — навигация идёт, промисы не исполняются никогда.
    if !disabled(cx, n) {
        n.upcoming_non_traverse.set(cx, Some(tracker));
    }
    let w = n.window(cx);
    match start {
        Start::Navigate(url, how) => crate::location::navigate(cx, w, url, how),
        Start::Reload => crate::location::reload(cx, w),
    }
    if n.upcoming_non_traverse.get(cx).is_some_and(|t| Gc::ptr_eq(t, tracker)) {
        n.upcoming_non_traverse.set(cx, None);
        return early_dom_error(cx, "AbortError", "Navigation was aborted");
    }
    tracker.result(cx)
}

/// Blink `traverseTo` после выбора ключа.
fn traverse_to<'s>(
    cx: &mut Scope<'s, '_>,
    n: Gc<'s, Navigation>,
    key: &str,
    info: Option<JsValue<'s>>,
) -> NavigationResult<'s> {
    if let Some(r) = shared_navigation_checks(cx, n, "traverseTo()/back()/forward()") {
        return r;
    }
    if disabled(cx, n) || index_of_key(cx, n, key).is_none() {
        return early_dom_error(cx, "InvalidStateError", "Invalid key");
    }
    if let Some(c) = current_entry(cx, n)
        && &*c.key == key
    {
        return early_success(cx, c);
    }
    let existing = (0..n.upcoming_traverse.len(cx))
        .filter_map(|i| n.upcoming_traverse.get(cx, i))
        .find(|t| t.key.as_deref() == Some(key));
    if let Some(t) = existing {
        return t.result(cx);
    }
    let Ok(t) = Tracker::new(cx, info, Some(key), None) else { return terminated() };
    n.upcoming_traverse.push(cx, t);
    let h = n.history(cx);
    History::traverse_to_key(h, cx, key);
    t.result(cx)
}

impl NavigationMethods<Dom> for Navigation {
    fn current_entry<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, NavigationHistoryEntry>> {
        current_entry(cx, this)
    }
    fn entries<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        if disabled(cx, this) {
            return Vec::new();
        }
        (0..this.entries.len(cx)).filter_map(|i| this.entries.get(cx, i)).map(AnyGc::from).collect()
    }
    /// Blink `updateCurrentEntry`.
    fn update_current_entry<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: NavigationUpdateCurrentEntryOptions<'s>,
    ) -> Fallible<()> {
        let Some(cur) = current_entry(cx, this) else {
            return Err(Error::Dom {
                name: "InvalidStateError",
                message: "updateCurrent() cannot be called when navigation.current is null.".into(),
            });
        };
        let s = Serialized::serialize(cx, options.state, true)?;
        NavigationHistoryEntry::set_and_save_state(cur, cx, Some(s));
        let w = this.window(cx);
        let e = Event::new(cx, EventKind::NavigationCurrentEntryChange, "currententrychange".into(), &plain_init(false), true);
        let d = NavData::new(cx, w);
        d.from.set(cx, Some(cur));
        e.nav.set(cx, Some(d));
        events::dispatch(cx, Target::Nav(this), e, None);
        Ok(())
    }
    fn transition<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, NavigationTransition>> {
        this.transition.get(cx)
    }
    fn activation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, NavigationActivation>> {
        if disabled(cx, this) {
            return None;
        }
        this.activation.get(cx)
    }
    fn can_go_back<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        !disabled(cx, this) && this.current.get(cx) > 0
    }
    fn can_go_forward<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        let c = this.current.get(cx);
        !disabled(cx, this) && c != -1 && (c as usize) + 1 < this.entries.len(cx)
    }
    /// Blink `NavigationApi::navigate`.
    fn navigate<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        url: String,
        options: NavigationNavigateOptions<'s>,
    ) -> NavigationResult<'s> {
        let w = this.window(cx);
        let base = Window::base_url(w, cx);
        let completed = Url::join(&base, &url);
        if !completed.is_valid() {
            return early_dom_error(cx, "SyntaxError", &format!("Invalid URL '{}'.", completed.as_str()));
        }
        if completed.protocol() == "javascript" {
            return early_dom_error(cx, "NotSupportedError", "The javascript: protocol is not supported");
        }
        let mut state = None;
        if let Some(v) = options.state {
            match serialize_state(cx, v) {
                Ok(s) => state = Some(s),
                Err(r) => return r,
            }
        }
        if options.history == NavigationHistoryBehavior::Push
            && w.frames_state(cx).is_some_and(|f| f.initial.get(cx))
        {
            return early_dom_error(
                cx,
                "NotSupportedError",
                "A \"push\" navigation was explicitly requested, but only a \"replace\" navigation is possible while on the initial about:blank document.",
            );
        }
        let how = match options.history {
            NavigationHistoryBehavior::Replace => Handling::Replace,
            _ => Handling::Push,
        };
        perform_non_traverse(cx, this, state, options.base.info, Start::Navigate(completed, how))
    }
    /// Blink `NavigationApi::reload`.
    fn reload<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: NavigationReloadOptions<'s>,
    ) -> NavigationResult<'s> {
        let state = match options.state {
            Some(v) => match serialize_state(cx, v) {
                Ok(s) => Some(s),
                Err(r) => return r,
            },
            None => current_entry(cx, this).and_then(|c| c.state.with(cx, |s| s.clone())),
        };
        perform_non_traverse(cx, this, state, options.base.info, Start::Reload)
    }
    fn traverse_to<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        key: String,
        options: NavigationOptions<'s>,
    ) -> NavigationResult<'s> {
        traverse_to(cx, this, &key, options.info)
    }
    fn back<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: NavigationOptions<'s>) -> NavigationResult<'s> {
        if !Self::can_go_back(this, cx) {
            return early_dom_error(cx, "InvalidStateError", "Cannot go back");
        }
        let i = (this.current.get(cx) - 1) as usize;
        let key = this.entries.get(cx, i).map(|e| e.key.to_string()).unwrap_or_default();
        traverse_to(cx, this, &key, options.info)
    }
    fn forward<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: NavigationOptions<'s>,
    ) -> NavigationResult<'s> {
        if !Self::can_go_forward(this, cx) {
            return early_dom_error(cx, "InvalidStateError", "Cannot go forward");
        }
        let i = (this.current.get(cx) + 1) as usize;
        let key = this.entries.get(cx, i).map(|e| e.key.to_string()).unwrap_or_default();
        traverse_to(cx, this, &key, options.info)
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl EventTargetMethods<Dom> for Navigation {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Nav(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Nav(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Nav(this), event)
    }
}

impl EventTargetMethods<Dom> for NavigationHistoryEntry {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::NavEntry(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::NavEntry(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::NavEntry(this), event)
    }
}
