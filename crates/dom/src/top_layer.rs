// Copyright (C) 1999 Lars Knoll (knoll@kde.org)
// Copyright (C) 2004, 2005, 2006, 2007, 2008, 2009, 2011, 2012 Apple Inc. All rights reserved.
// Copyright (C) 2008, 2009, 2011, 2012 Google Inc. All rights reserved.
// Copyright 2021 The Chromium Authors
//
// Use of this source code is governed by the BSD-style license of the Chromium sources
// (third_party/chromium-data/LICENSE).
//
// Перенесено из Chromium 157.0.8103.78,
// third_party/blink/renderer/core/dom/document.cc (список верхнего слоя),
// third_party/blink/renderer/core/dom/element.cc (`SetIsInTopLayer`, `IsDialogInTopLayer`),
// third_party/blink/renderer/core/html/html_dialog_element.cc (`InertSubtreesChanged`,
// `DispatchToggleEvents`),
// third_party/blink/renderer/core/html/closewatcher/close_watcher.cc.

//! Верхний слой документа (HTML «top layer», Blink `Document::top_layer_elements_`): список
//! элементов по порядку входа и ожидающие удаления (`overlay`), флаги элемента для `:modal`,
//! `:popover-open` и внутренних псевдоклассов слоя, стек наблюдателей закрытия (HTML «close
//! watcher», Blink `CloseWatcher::WatcherStack`) с Escape, цели нажатия и отпускания для лёгкого
//! закрытия и задача `toggle`.
//!
//! Данные — в редких данных узла ([`Data`]): у документа — список и стек, у элемента — флаги,
//! «previously focused element», ожидающее `toggle` и наблюдатели закрытия.

use crate::Window;
use crate::events::{self, Target};
use crate::node::{self, Node, StyleDirt, TreeBump};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Gc, GcCell, Member, MemberVec, Root, Scope, Trace};
use untra_style::DomState;

/// Причина входа в слой (Blink `Document::TopLayerReason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    Dialog,
    Popover,
    #[allow(dead_code)] // вызывающий — Fullscreen API (вне задачи)
    Fullscreen,
}

/// Флаги элемента.
#[derive(Clone, Copy, Default)]
struct ElFlags {
    /// Blink `ElementFlags::kIsInTopLayer`.
    in_top_layer: bool,
    /// Blink `HTMLDialogElement::is_modal_`.
    modal: bool,
    /// Blink `PopoverVisibilityState::kShowing`.
    popover_showing: bool,
}

/// Ожидающее событие `toggle` элемента (Blink `pending_toggle_event_`): состояния `open` до и
/// после, номер задачи — прежняя задача отменяется новой (`PostCancellableTask`). `detached` —
/// задачи, отвязанные от элемента без отмены (Blink `RemovePopoverData`): рассылают своё.
#[derive(Default)]
struct Toggle {
    pending: Option<(bool, bool)>,
    seq: u64,
    detached: Vec<(u64, (bool, bool))>,
}

impl Toggle {
    /// HTML «queue a popover toggle event task» / Blink `DispatchToggleEvents`: ожидающее
    /// событие отменяется, его `oldState` переходит к новому. Возврат — номер задачи.
    fn queue(&mut self, old_open: bool, new_open: bool) -> u64 {
        let old = self.pending.map_or(old_open, |(o, _)| o);
        self.pending = Some((old, new_open));
        self.seq += 1;
        self.seq
    }

    /// Задача `seq` рассылает `(oldState, newState)`, если её не сменила более поздняя.
    fn take(&mut self, seq: u64) -> Option<(bool, bool)> {
        if self.seq == seq && self.pending.is_some() {
            return self.pending.take();
        }
        let i = self.detached.iter().position(|d| d.0 == seq)?;
        Some(self.detached.swap_remove(i).1)
    }

    /// Ожидающая задача больше не объединяется с новыми, но рассылает своё событие.
    fn detach(&mut self) {
        if let Some(p) = self.pending.take() {
            self.detached.push((self.seq, p));
        }
    }
}

/// Стек наблюдателей документа (Blink `WatcherStack`) и история активации кадра (Blink
/// `history_user_activation_state_`).
#[derive(Clone, Copy)]
struct Stack {
    allowed_groups: usize,
    next_new_group: bool,
    history_active: bool,
}

impl Default for Stack {
    fn default() -> Self {
        Stack { allowed_groups: 1, next_new_group: true, history_active: false }
    }
}

impl Stack {
    /// Blink `WatcherStack::Add` при `groups` группах: `true` — наблюдатель открывает новую
    /// группу, иначе входит в последнюю.
    fn add(&mut self, groups: usize) -> bool {
        self.next_new_group = true;
        groups < self.allowed_groups
    }

    /// Blink `WatcherStack::SetHadUserInteraction(true)` и история активации кадра: новая
    /// разрешённая группа — не больше одной на каждое добавление.
    fn user_interaction(&mut self) {
        self.history_active = true;
        if self.next_new_group {
            self.allowed_groups += 1;
        }
        self.next_new_group = false;
    }

    /// Blink `LocalFrame::ConsumeHistoryUserActivation` (local_frame.cc:3094).
    fn consume_history(&mut self) {
        self.history_active = false;
    }

    /// Хвост Blink `WatcherStack::Signal`.
    fn signaled(&mut self) {
        if self.allowed_groups > 1 {
            self.allowed_groups -= 1;
        }
    }

    /// Blink `WatcherStack::CancelEventCanBeCancelable` при `groups` группах.
    fn cancelable(&self, groups: usize) -> bool {
        groups < self.allowed_groups && self.history_active
    }
}

/// Состояние документа, не относящееся к GC.
#[derive(Clone, Copy, Default)]
struct DocState {
    /// Идёт [`remove_finished`] (стиль ожидающих считается через тот же вход).
    removing: bool,
    /// Задача «focus fixup» поставлена (Blink `clear_focused_element_timer_.IsActive()`).
    focus_fixup: bool,
    /// Точки клиента нажатия и отпускания (Blink `PointerEventFactory::PointerTarget`).
    down_at: (f64, f64),
    up_at: (f64, f64),
}

/// Верхний слой у узла: часть документа и часть элемента.
#[derive(Trace)]
pub(crate) struct Data {
    /// Blink `top_layer_elements_`.
    elements: MemberVec<Node>,
    /// Blink `top_layer_elements_pending_removal_`: элементы и причины по порядку.
    pending: MemberVec<Node>,
    #[no_trace]
    reasons: GcCell<Vec<Reason>>,
    /// Группы стека наблюдателей.
    groups: MemberVec<Group>,
    #[no_trace]
    stack: GcCell<Stack>,
    /// Цели последних `pointerdown`/`pointerup` (Blink `SetPointerDownTarget`/`SetPointerUpTarget`).
    pointer_down: Member<Node>,
    pointer_up: Member<Node>,
    #[no_trace]
    doc: GcCell<DocState>,
    #[no_trace]
    flags: GcCell<ElFlags>,
    /// HTML «previously focused element» всплывающего элемента (у диалога — в `dialog`).
    previously_focused: Member<Node>,
    #[no_trace]
    toggle: GcCell<Toggle>,
    /// Своё ожидающее `toggle` диалога (Blink `HTMLDialogElement::pending_toggle_event_`).
    #[no_trace]
    dialog_toggle: GcCell<Toggle>,
    /// Наблюдатели закрытия элемента: диалога и всплывающего элемента.
    dialog_watcher: Member<Watcher>,
    popover_watcher: Member<Watcher>,
    /// Popover API элемента и документа (`popover.rs`).
    popover: Member<crate::popover::Data>,
    /// Диалог, список открытых диалогов документа и тип кнопки (`html_dialog.rs`).
    dialog: Member<crate::html_dialog::Data>,
}

/// Группа стека наблюдателей.
#[derive(Trace)]
struct Group {
    watchers: MemberVec<Watcher>,
}

/// Действия владельца наблюдателя (слушатели `cancel`/`close` Blink `CloseWatcher` у диалога и
/// всплывающего элемента). `cancel` получает «отменяемо» и возвращает «не отменено».
#[derive(Clone, Copy)]
pub(crate) struct Client {
    pub(crate) cancel: for<'s, 'i> fn(&mut Scope<'s, 'i>, Gc<'s, Node>, bool) -> bool,
    pub(crate) close: for<'s, 'i> fn(&mut Scope<'s, 'i>, Gc<'s, Node>),
}

#[derive(Clone, Copy)]
struct WatcherState {
    enabled: bool,
    closed: bool,
    dispatching_cancel: bool,
}

/// Наблюдатель закрытия (Blink `CloseWatcher` без интерфейса для страницы).
#[derive(Trace)]
pub(crate) struct Watcher {
    /// Документ окна, в стеке которого наблюдатель (Blink `DomWindow()`).
    doc: Member<Node>,
    owner: Member<Node>,
    #[no_trace]
    state: GcCell<WatcherState>,
    #[no_trace]
    client: Client,
}

fn data<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Data>> {
    n.rare(cx)?.top_layer.get(cx)
}

fn ensure<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Gc<'s, Data> {
    let rare = n.ensure_rare(cx);
    if let Some(d) = rare.top_layer.get(cx) {
        return d;
    }
    let d = Gc::new(
        cx,
        Data {
            elements: MemberVec::new(),
            pending: MemberVec::new(),
            reasons: GcCell::new(Vec::new()),
            groups: MemberVec::new(),
            stack: GcCell::new(Stack::default()),
            pointer_down: Member::empty(),
            pointer_up: Member::empty(),
            doc: GcCell::new(DocState::default()),
            flags: GcCell::new(ElFlags::default()),
            previously_focused: Member::empty(),
            toggle: GcCell::new(Toggle::default()),
            dialog_toggle: GcCell::new(Toggle::default()),
            dialog_watcher: Member::empty(),
            popover_watcher: Member::empty(),
            popover: Member::empty(),
            dialog: Member::empty(),
        },
    );
    rare.top_layer.set(cx, Some(d));
    d
}

fn flags<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> ElFlags {
    data(cx, el).map(|d| d.flags.get(cx)).unwrap_or_default()
}

fn position<'s, T: Trace + 'static>(cx: &mut Scope<'s, '_>, list: &MemberVec<T>, x: Gc<'s, T>) -> Option<usize> {
    (0..list.len(cx)).find(|&i| list.get(cx, i).is_some_and(|y| Gc::ptr_eq(x, y)))
}

fn same<'s>(a: Option<Gc<'s, Node>>, b: Option<Gc<'s, Node>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// Документ, к списку которого относится элемент.
fn doc_data<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<(Gc<'s, Node>, Gc<'s, Data>)> {
    let doc = node::doc_of(cx, el)?;
    Some((doc, ensure(cx, doc)))
}

/// Точечная инвалидация состояний `states` элемента (Blink `PseudoStateChanged`).
fn changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, states: &'static [DomState]) {
    let edit = node::bump_dirty(cx, TreeBump::Other, el, StyleDirt::State(states));
    crate::rendering::element_state_changed(cx, el, edit);
}

// --- флаги элемента ---

/// Blink `Element::IsInTopLayer`.
pub(crate) fn in_top_layer<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    flags(cx, el).in_top_layer
}

/// Blink `HTMLDialogElement::IsModal`.
pub(crate) fn is_modal<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    flags(cx, el).modal
}

/// Blink `HTMLDialogElement::SetIsModal`: `:modal` меняется только при смене флага.
pub(crate) fn set_modal<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, modal: bool) {
    if flags(cx, el).modal == modal {
        return;
    }
    let doc = node::doc_of(cx, el);
    let old = doc.and_then(|d| active_modal_dialog(cx, d));
    ensure(cx, el).flags.with(cx, |f| f.modal = modal);
    changed(cx, el, &[DomState::Modal, DomState::TopLayer]);
    if let Some(doc) = doc {
        inert_subtrees_changed(cx, doc, old);
    }
}

/// Всплывающий элемент показан (Blink `PopoverVisibilityState::kShowing`).
pub(crate) fn popover_showing<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    flags(cx, el).popover_showing
}

/// Смена состояния показа всплывающего элемента (Blink `PopoverData::setVisibilityState` с
/// `PseudoStateChanged(kPseudoPopoverOpen)`).
pub(crate) fn set_popover_showing<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, showing: bool) {
    if flags(cx, el).popover_showing == showing {
        return;
    }
    ensure(cx, el).flags.with(cx, |f| f.popover_showing = showing);
    changed(cx, el, &[DomState::PopoverOpen, DomState::TopLayer]);
}

/// `:popover-open` (selector_checker.cc:2993): HTML-элемент с атрибутом `popover` показан.
pub(crate) fn popover_open<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    crate::popover::open(cx, el)
}

/// Blink `Element::IsDialogInTopLayer` (element.cc:1919): диалог в слое модальный или уходит из
/// слоя по причине диалога.
pub(crate) fn dialog_in_top_layer<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let f = flags(cx, el);
    f.in_top_layer && el.is_html_element("dialog") && (f.modal || pending_reason(cx, el) == Some(Reason::Dialog))
}

/// Blink `Element::IsPopoverInTopLayer` (element.cc:1900).
pub(crate) fn popover_in_top_layer<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let f = flags(cx, el);
    f.in_top_layer
        && el.is_html_element_any_ns()
        && el.with_attribute(cx, "popover", |v| v.is_some())
        && (f.popover_showing || pending_reason(cx, el) == Some(Reason::Popover))
}

/// Blink `Element::SetIsInTopLayer`: `:hover`, `:active` и `:focus-within` останавливаются на
/// элементе слоя — их цепочки через элемент перестраиваются ([`crate::user_state::rechain`]).
fn set_in_top_layer<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, on: bool) {
    if in_top_layer(cx, el) == on {
        return;
    }
    crate::user_state::rechain(cx, el, on);
}

/// Запись флага слоя между снятием и постановкой цепочек [`crate::user_state::rechain`].
pub(crate) fn write_in_top_layer<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, on: bool) {
    ensure(cx, el).flags.with(cx, |f| f.in_top_layer = on);
    changed(cx, el, &[DomState::TopLayer]);
}

// --- список документа ---

/// Элементы слоя документа по порядку (Blink `TopLayerElements`).
pub(crate) fn elements<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Vec<Root<Node>> {
    let Some(d) = data(cx, doc) else { return Vec::new() };
    (0..d.elements.len(cx)).filter_map(|i| d.elements.get(cx, i)).map(Root::new).collect()
}

/// Есть ли у документа элементы слоя.
pub(crate) fn any<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    data(cx, doc).is_some_and(|d| !d.elements.is_empty(cx))
}

/// Blink `Document::AddToTopLayer` (без `::backdrop`: псевдоэлементов в списке нет). Элемент,
/// ожидающий удаления, сначала удаляется сразу и входит в конец заново.
pub(crate) fn add<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some((doc, d)) = doc_data(cx, el) else { return };
    let in_layer = in_top_layer(cx, el);
    match add_step(in_layer, in_layer && pending_reason(cx, el).is_some()) {
        AddStep::Keep => return,
        AddStep::MoveToEnd => remove_immediately(cx, el),
        AddStep::Append => {}
    }
    let old = active_modal_dialog(cx, doc);
    d.elements.push(cx, el);
    set_in_top_layer(cx, el, true);
    inert_subtrees_changed(cx, doc, old);
}

/// Blink `Document::ScheduleForTopLayerRemoval`: элемент остаётся в слое, пока его `overlay`
/// не станет `none` ([`remove_finished`]).
pub(crate) fn schedule_for_removal<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, reason: Reason) {
    if !in_top_layer(cx, el) {
        return;
    }
    let Some((doc, d)) = doc_data(cx, el) else { return };
    let old = active_modal_dialog(cx, doc);
    if position(cx, &d.pending, el).is_none() {
        d.pending.push(cx, el);
        d.reasons.with(cx, |r| r.push(reason));
    }
    changed(cx, el, &[DomState::TopLayer]);
    inert_subtrees_changed(cx, doc, old);
}

/// Причина ожидающего удаления элемента (Blink `IsScheduledForTopLayerRemoval`).
pub(crate) fn pending_reason<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Reason> {
    let doc = node::doc_of(cx, el)?;
    let d = data(cx, doc)?;
    let i = position(cx, &d.pending, el)?;
    d.reasons.with(cx, |r| r.get(i).copied())
}

/// Blink `Document::RemoveFinishedTopLayerElements` (после обновления стилей,
/// `PostStyleUpdateScope`): удаляются ожидающие без стиля или с `overlay: none`. Вызывается на
/// входе вычисления стиля и раскладки документа; стиль ожидающих считается тем же входом —
/// повторный вход пропускается.
pub(crate) fn remove_finished<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let Some(d) = data(cx, doc) else { return };
    if d.pending.is_empty(cx) || d.doc.get(cx).removing {
        return;
    }
    d.doc.with(cx, |s| s.removing = true);
    let pending: Vec<Root<Node>> = (0..d.pending.len(cx)).filter_map(|i| d.pending.get(cx, i)).map(Root::new).collect();
    let mut done = Vec::new();
    for p in pending {
        let el = p.get(cx);
        let overlay = crate::style::computed_style(cx, el).map(|v| v.value("overlay"));
        if removal_finished(overlay.as_ref().map(Option::as_deref)) {
            done.push(p);
        }
    }
    d.doc.with(cx, |s| s.removing = false);
    for p in done {
        let el = p.get(cx);
        remove_immediately(cx, el);
    }
}

/// Ожидающий удаления уходит (document.cc:8772): стиля нет (`Some` — есть, внутри — значение
/// `overlay`) или `overlay: none` (`OverlayProperty` в 157 — stable).
fn removal_finished(overlay: Option<Option<&str>>) -> bool {
    overlay.is_none_or(|o| o.is_none_or(|o| o == "none"))
}

/// Blink `Document::RemoveFromTopLayerImmediately`.
pub(crate) fn remove_immediately<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if !in_top_layer(cx, el) {
        return;
    }
    let Some(doc) = node::doc_of(cx, el) else { return };
    let old = active_modal_dialog(cx, doc);
    if let Some(d) = data(cx, doc) {
        if let Some(i) = position(cx, &d.elements, el) {
            d.elements.remove(cx, i);
        }
        if let Some(i) = position(cx, &d.pending, el) {
            d.pending.remove(cx, i);
            d.reasons.with(cx, |r| {
                r.remove(i);
            });
        }
    }
    set_in_top_layer(cx, el, false);
    inert_subtrees_changed(cx, doc, old);
}

/// Blink `Document::ActiveModalDialog`: последний модальный диалог слоя, кроме уходящих.
pub(crate) fn active_modal_dialog<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let d = data(cx, doc)?;
    let mut entries = Vec::new();
    for i in 0..d.elements.len(cx) {
        let Some(el) = d.elements.get(cx, i) else { continue };
        entries.push((el, el.is_html_element("dialog") && is_modal(cx, el), position(cx, &d.pending, el).is_some()));
    }
    let flags: Vec<(bool, bool)> = entries.iter().map(|&(_, m, p)| (m, p)).collect();
    last_active_modal(&flags).map(|i| entries[i].0)
}

/// Индекс активного модального диалога в списке `(модальный диалог, ожидает удаления)`:
/// последний модальный, кроме уходящих (Blink `ActiveModalDialog`, обход с конца).
fn last_active_modal(entries: &[(bool, bool)]) -> Option<usize> {
    entries.iter().rposition(|&(modal, pending)| modal && !pending)
}

/// Шаг Blink `Document::AddToTopLayer` по состоянию элемента.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AddStep {
    /// Уже в слое и не уходит — ничего.
    Keep,
    /// Не в слое — в конец.
    Append,
    /// Ожидает удаления — удалить сразу и войти в конец.
    MoveToEnd,
}

fn add_step(in_layer: bool, pending: bool) -> AddStep {
    match (in_layer, pending) {
        (false, _) => AddStep::Append,
        (true, false) => AddStep::Keep,
        (true, true) => AddStep::MoveToEnd,
    }
}

/// Модальный корень для инертности (Blink style_resolver.cc:565): активный модальный диалог;
/// полноэкранного элемента нет.
pub(crate) fn modal_root<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    active_modal_dialog(cx, doc)
}

/// Blink `InertSubtreesChanged` (html_dialog_element.cc:113): при смене активного модального
/// диалога с `old` — пересчёт инертности: прежнего и нового диалога, если есть оба, иначе
/// корня документа (инертность наследуется от него).
pub(crate) fn inert_subtrees_changed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, old: Option<Gc<'s, Node>>) {
    let new = active_modal_dialog(cx, doc);
    match inert_recalc(same(old, new), old.is_some(), new.is_some()) {
        InertRecalc::Unchanged => {}
        InertRecalc::Dialogs => {
            for d in [old, new].into_iter().flatten() {
                changed(cx, d, &[]);
            }
        }
        InertRecalc::Root => {
            if let Some(root) = crate::document::document_element(cx, doc) {
                changed(cx, root, &[]);
            }
        }
    }
}

/// Что пересчитать при смене активного модального диалога (Blink `InertSubtreesChanged`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InertRecalc {
    Unchanged,
    /// Прежний и новый диалог.
    Dialogs,
    /// Корень документа (и элемент полноэкранного режима — его нет).
    Root,
}

fn inert_recalc(same: bool, old: bool, new: bool) -> InertRecalc {
    if same {
        InertRecalc::Unchanged
    } else if old && new {
        InertRecalc::Dialogs
    } else {
        InertRecalc::Root
    }
}

/// Шаги удаления (Blink `Element::RemovedFrom`, `HTMLDialogElement::RemovedFrom`) после
/// отсоединения `child`: элементы слоя, ставшие неподключёнными, удаляются сразу (диалог — уже
/// не модальный, с пересчётом инертности); их наблюдатели закрытия снимаются.
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, child: Gc<'s, Node>) {
    let Some(doc) = node::doc_of(cx, child) else { return };
    let Some(d) = data(cx, doc) else { return };
    crate::html_dialog::removed(cx, doc);
    if d.elements.is_empty(cx) && d.groups.is_empty(cx) {
        return;
    }
    let old = active_modal_dialog(cx, doc);
    for el in elements(cx, doc) {
        let el = el.get(cx);
        if crate::shadow::is_connected(cx, el) {
            continue;
        }
        // `HTMLElement::RemovedFrom` (html_element.cc:4003) — до `Element::RemovedFrom`.
        if popover_showing(cx, el) {
            popover_removed(cx, el);
        }
        remove_immediately(cx, el);
        if el.is_html_element("dialog") {
            set_modal(cx, el, false);
        }
    }
    let mut gone = Vec::new();
    for g in 0..d.groups.len(cx) {
        let Some(group) = d.groups.get(cx, g) else { continue };
        for i in 0..group.watchers.len(cx) {
            if let Some(w) = group.watchers.get(cx, i)
                && w.owner.get(cx).is_some_and(|o| !crate::shadow::is_connected(cx, o))
            {
                gone.push(Root::new(w));
            }
        }
    }
    for w in gone {
        let w = w.get(cx);
        destroy_watcher(cx, w);
    }
    inert_subtrees_changed(cx, doc, old);
}

/// Показанный всплывающий элемент снят из документа (Blink `HTMLElement::RemovedFrom` →
/// `HidePopoverInternal` без событий и ожидания).
fn popover_removed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    crate::popover::removed(cx, el);
}

/// Ожидающий `toggle` отвязывается от элемента (Blink `Element::RemovePopoverData`).
pub(crate) fn detach_toggle<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if let Some(d) = data(cx, el) {
        d.toggle.with(cx, Toggle::detach);
    }
}

/// Состояние Popover API узла.
pub(crate) fn popover<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, crate::popover::Data>> {
    data(cx, n)?.popover.get(cx)
}

/// Запись состояния Popover API узла.
pub(crate) fn set_popover<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, p: Gc<'s, crate::popover::Data>) {
    ensure(cx, n).popover.set(cx, Some(p));
}

impl Data {
    /// Ожидающее `toggle` диалога или всплывающего элемента.
    fn pending_toggle(&self, reason: Reason) -> &GcCell<Toggle> {
        if reason == Reason::Dialog { &self.dialog_toggle } else { &self.toggle }
    }
}

/// Состояние диалога, документа или кнопки (`html_dialog.rs`).
pub(crate) fn dialog<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, crate::html_dialog::Data>> {
    data(cx, n)?.dialog.get(cx)
}

/// Запись состояния диалога, документа или кнопки.
pub(crate) fn set_dialog<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, d: Gc<'s, crate::html_dialog::Data>) {
    ensure(cx, n).dialog.set(cx, Some(d));
}

// --- фокус ---

/// HTML «previously focused element» элемента `el`.
pub(crate) fn set_previously_focused<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, focused: Option<Gc<'s, Node>>) {
    ensure(cx, el).previously_focused.set(cx, focused);
}

/// Забирает «previously focused element» элемента `el`.
pub(crate) fn take_previously_focused<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let d = data(cx, el)?;
    let f = d.previously_focused.get(cx);
    d.previously_focused.set(cx, None);
    f
}

/// Фокус в плоском поддереве `el` (Blink `FlatTreeTraversal::Contains` у `FocusedElement` при
/// закрытии диалога).
pub(crate) fn has_focus_within<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let Some(doc) = node::doc_of(cx, el) else { return false };
    let mut cur = crate::focus::active_element(cx, doc);
    while let Some(n) = cur {
        if Gc::ptr_eq(n, el) {
            return true;
        }
        cur = crate::flat_tree::parent(cx, n);
    }
    false
}

/// Фокус без прокрутки (`FocusParams` с `preventScroll`): прокрутки к элементу при фокусе нет —
/// это фокус из скрипта.
pub(crate) fn focus_without_scroll<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    crate::focus::focus_as(cx, el, crate::user_state::FocusType::Script);
}

/// Задача «focus fixup» документа поставлена (Blink `clear_focused_element_timer_`); `set` —
/// новое значение, возврат — прежнее.
pub(crate) fn swap_focus_fixup<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, set: bool) -> bool {
    let d = ensure(cx, doc);
    d.doc.with(cx, |s| std::mem::replace(&mut s.focus_fixup, set))
}

// --- лёгкое закрытие ---

/// Цель `pointerdown` (`down`) или `pointerup` с точкой клиента до рассылки события (Blink
/// `PointerEventManager::DispatchPointerEvent` при `LightDismissFromClick`).
pub(crate) fn pointer_target<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, down: bool, target: Gc<'s, Node>, at: (f64, f64)) {
    let d = ensure(cx, doc);
    if down {
        d.pointer_down.set(cx, Some(target));
        d.doc.with(cx, |s| s.down_at = at);
    } else {
        d.pointer_up.set(cx, Some(target));
        d.doc.with(cx, |s| s.up_at = at);
    }
}

/// Перед `click` (Blink `MouseEventManager::DispatchMouseEvent`, mouse_event_manager.cc:252):
/// при подключённых целях нажатия и отпускания — лёгкое закрытие всплывающих элементов, затем
/// диалогов.
pub(crate) fn light_dismiss_for_click<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let Some(d) = data(cx, doc) else { return };
    let (Some(down), Some(up)) = (d.pointer_down.get(cx), d.pointer_up.get(cx)) else { return };
    if !crate::shadow::is_connected(cx, down) || !crate::shadow::is_connected(cx, up) {
        return;
    }
    let s = d.doc.get(cx);
    let (down, up) = (Root::new(down), Root::new(up));
    let (dn, un) = (down.get(cx), up.get(cx));
    popover_light_dismiss_for_click(cx, dn, un);
    let (dn, un) = (down.get(cx), up.get(cx));
    crate::html_dialog::light_dismiss_for_click(cx, (dn, s.down_at), (un, s.up_at));
}

/// Blink `HTMLElement::HandlePopoverLightDismissForClick`.
fn popover_light_dismiss_for_click<'s>(cx: &mut Scope<'s, '_>, down: Gc<'s, Node>, up: Gc<'s, Node>) {
    crate::popover::light_dismiss_for_click(cx, down, up);
}

// --- наблюдатели закрытия ---

fn watcher_slot(d: &Data, reason: Reason) -> Option<&Member<Watcher>> {
    match reason {
        Reason::Dialog => Some(&d.dialog_watcher),
        Reason::Popover => Some(&d.popover_watcher),
        Reason::Fullscreen => None,
    }
}

fn watcher_of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, reason: Reason) -> Option<Gc<'s, Watcher>> {
    let d = data(cx, el)?;
    watcher_slot(&d, reason)?.get(cx)
}

/// Blink `CloseWatcher::Create(window)` для владельца `el` (`reason` — диалог или всплывающий
/// элемент): новый наблюдатель в стеке окна документа `el`, прежний того же вида снимается.
/// Без окна — `false`.
pub(crate) fn create_watcher<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, reason: Reason, client: Client) -> bool {
    let Some(doc) = node::doc_of(cx, el) else { return false };
    if node::window_of(cx, doc).is_none() || reason == Reason::Fullscreen {
        return false;
    }
    destroy(cx, el, reason);
    let w = Gc::new(
        cx,
        Watcher {
            doc: Member::empty(),
            owner: Member::empty(),
            state: GcCell::new(WatcherState { enabled: true, closed: false, dispatching_cancel: false }),
            client,
        },
    );
    w.doc.set(cx, Some(doc));
    w.owner.set(cx, Some(el));
    let d = ensure(cx, el);
    if let Some(slot) = watcher_slot(&d, reason) {
        slot.set(cx, Some(w));
    }
    stack_add(cx, doc, w);
    true
}

/// Blink `CloseWatcher::setEnabled`.
pub(crate) fn set_watcher_enabled<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, reason: Reason, enabled: bool) {
    if let Some(w) = watcher_of(cx, el, reason) {
        w.state.with(cx, |s| s.enabled = enabled);
    }
}

/// Blink `CloseWatcher::RequestClose` наблюдателя `el`; `always` — `kAlways` (иначе
/// `cancel` отменяем только при истории активации). Возврат — не отменено.
pub(crate) fn request_close<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, reason: Reason, always: bool) -> bool {
    match watcher_of(cx, el, reason) {
        Some(w) => watcher_request_close(cx, w, always),
        None => true,
    }
}

/// Blink `CloseWatcher::destroy` наблюдателя `el`; ссылка элемента на него снимается.
pub(crate) fn destroy<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, reason: Reason) {
    let Some(d) = data(cx, el) else { return };
    let Some(slot) = watcher_slot(&d, reason) else { return };
    if let Some(w) = slot.get(cx) {
        slot.set(cx, None);
        destroy_watcher(cx, w);
    }
}

fn any_enabled<'s>(cx: &mut Scope<'s, '_>, d: Gc<'s, Data>) -> bool {
    (0..d.groups.len(cx)).any(|g| {
        d.groups.get(cx, g).is_some_and(|group| {
            (0..group.watchers.len(cx)).any(|i| group.watchers.get(cx, i).is_some_and(|w| w.state.get(cx).enabled))
        })
    })
}

/// Blink `WatcherStack::Add`.
fn stack_add<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, w: Gc<'s, Watcher>) {
    let d = ensure(cx, doc);
    let n = d.groups.len(cx);
    let new_group = d.stack.with(cx, |s| s.add(n));
    match d.groups.get(cx, n.wrapping_sub(1)).filter(|_| !new_group) {
        Some(last) => last.watchers.push(cx, w),
        None => {
            let group = Gc::new(cx, Group { watchers: MemberVec::new() });
            group.watchers.push(cx, w);
            d.groups.push(cx, group);
        }
    }
}

/// Blink `WatcherStack::Remove`: пустая группа уходит.
fn stack_remove<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, w: Gc<'s, Watcher>) {
    let Some(d) = data(cx, doc) else { return };
    for g in 0..d.groups.len(cx) {
        let Some(group) = d.groups.get(cx, g) else { continue };
        if let Some(i) = position(cx, &group.watchers, w) {
            group.watchers.remove(cx, i);
            if group.watchers.is_empty(cx) {
                d.groups.remove(cx, g);
            }
            return;
        }
    }
}

/// Blink `LocalFrame::SetHadUserInteraction(true)` окна документа `doc` (из
/// `Frame::NotifyUserActivationInFrame`): история активации и новая разрешённая группа стека.
pub(crate) fn had_user_interaction<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let d = ensure(cx, doc);
    d.stack.with(cx, Stack::user_interaction);
}

/// Blink `LocalFrame::ConsumeHistoryUserActivation`: у всех окон дерева кадров вершины `w`.
fn consume_history<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let top = crate::submission::top(cx, w);
    let mut cur = Some(top);
    while let Some(x) = cur {
        let doc = x.document(cx);
        if let Some(d) = data(cx, doc) {
            d.stack.with(cx, Stack::consume_history);
        }
        cur = crate::submission::next_frame(cx, x, top);
    }
}

/// Blink `WatcherStack::EscapeKeyHandler` (из `DefaultEscapeEventHandler`): доверенное нажатие
/// Escape (`keyCode` 27) без обработки по умолчанию при включённых наблюдателях.
pub(crate) fn escape_key<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, key_code: u32) {
    let Some(d) = data(cx, doc) else { return };
    if key_code == 27 && any_enabled(cx, d) {
        signal(cx, d);
    }
}

/// Blink `WatcherStack::Signal`: запрос закрытия последней группе с конца, до первой отмены.
fn signal<'s>(cx: &mut Scope<'s, '_>, d: Gc<'s, Data>) {
    let n = d.groups.len(cx);
    let Some(group) = n.checked_sub(1).and_then(|i| d.groups.get(cx, i)) else { return };
    let copy: Vec<Root<Watcher>> =
        (0..group.watchers.len(cx)).filter_map(|i| group.watchers.get(cx, i)).map(Root::new).collect();
    let d = Root::new(d);
    for w in copy.iter().rev() {
        let w = w.get(cx);
        if !watcher_request_close(cx, w, false) {
            break;
        }
    }
    let d = d.get(cx);
    d.stack.with(cx, Stack::signaled);
}

fn watcher_request_close<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Watcher>, always: bool) -> bool {
    let st = w.state.get(cx);
    if st.closed || st.dispatching_cancel {
        return true;
    }
    let Some(doc) = w.doc.get(cx) else { return true };
    if node::window_of(cx, doc).is_none() || !st.enabled {
        return true;
    }
    // Blink `CancelEventCanBeCancelable`.
    let cancelable = always
        || data(cx, doc).is_some_and(|d| {
            let groups = d.groups.len(cx);
            d.stack.get(cx).cancelable(groups)
        });
    let Some(owner) = w.owner.get(cx) else { return true };
    let root = Root::new(w);
    w.state.with(cx, |s| s.dispatching_cancel = true);
    let not_canceled = (w.client.cancel)(cx, owner, cancelable);
    let w = root.get(cx);
    w.state.with(cx, |s| s.dispatching_cancel = false);
    if !not_canceled {
        if let Some(doc) = w.doc.get(cx)
            && let Some(win) = node::window_of(cx, doc)
        {
            consume_history(cx, win);
        }
        return false;
    }
    watcher_close(cx, w);
    true
}

fn watcher_close<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Watcher>) {
    let st = w.state.get(cx);
    if st.closed || !st.enabled {
        return;
    }
    let Some(doc) = w.doc.get(cx) else { return };
    if node::window_of(cx, doc).is_none() {
        return;
    }
    destroy_watcher(cx, w);
    if let Some(owner) = w.owner.get(cx) {
        (w.client.close)(cx, owner);
    }
}

fn destroy_watcher<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Watcher>) {
    if w.state.get(cx).closed {
        return;
    }
    if let Some(doc) = w.doc.get(cx)
        && node::window_of(cx, doc).is_some()
    {
        stack_remove(cx, doc, w);
    }
    w.state.with(cx, |s| s.closed = true);
}

// --- события `beforetoggle`/`toggle` ---

fn state_name(open: bool) -> &'static str {
    if open { "open" } else { "closed" }
}

/// `beforetoggle` у `el` (Blink `DispatchToggleEvents`, первая половина): отменяемо только
/// открытие. Возврат — не отменено.
pub(crate) fn fire_beforetoggle<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, opening: bool, source: Option<Gc<'s, Node>>) -> bool {
    let e = events::toggle_event(cx, "beforetoggle", opening, state_name(!opening), state_name(opening), source);
    events::dispatch(cx, Target::Node(el), e, None)
}

/// Задача `toggle` у `el` (источник задач «DOM manipulation»): ожидающее событие заменяется
/// новым с прежним `oldState`, прежняя задача ничего не рассылает (Blink `PostCancellableTask`).
/// `reason` — чьё событие: у диалога и всплывающего элемента ожидающие события раздельны.
pub(crate) fn queue_toggle<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    reason: Reason,
    old_open: bool,
    new_open: bool,
    source: Option<Gc<'s, Node>>,
) {
    let d = ensure(cx, el);
    let seq = d.pending_toggle(reason).with(cx, |t| t.queue(old_open, new_open));
    let (el, source) = (Root::new(el), source.map(Root::new));
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let el = el.get(cx);
        let Some(d) = data(cx, el) else { return Ok(()) };
        let Some((old, new)) = d.pending_toggle(reason).with(cx, |t| t.take(seq)) else {
            return Ok(());
        };
        let source = source.as_ref().map(|s| s.get(cx));
        let e = events::toggle_event(cx, "toggle", false, state_name(old), state_name(new), source);
        events::dispatch(cx, Target::Node(el), e, None);
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use super::{AddStep, InertRecalc, Stack, Toggle, add_step, inert_recalc, last_active_modal, removal_finished};

    /// Модель групп `WatcherStack` (close_watcher.cc:83 `Add`, :166 `Signal`) над [`Stack`].
    #[derive(Default)]
    struct Groups {
        stack: Stack,
        groups: Vec<Vec<u32>>,
    }

    impl Groups {
        fn add(&mut self, w: u32) {
            if self.stack.add(self.groups.len()) {
                self.groups.push(vec![w]);
            } else {
                self.groups.last_mut().expect("группа").push(w);
            }
        }

        /// `Signal` без отмен: последняя группа закрывается с конца.
        fn signal(&mut self) -> Vec<u32> {
            let mut closed = self.groups.pop().unwrap_or_default();
            closed.reverse();
            self.stack.signaled();
            closed
        }

        fn shape(&self) -> Vec<usize> {
            self.groups.iter().map(Vec::len).collect()
        }
    }

    /// Без активации наблюдатели собираются в одну группу и закрываются вместе (WPT
    /// close-watcher/user-activation/nn-CloseWatcher.html, nnn-CloseWatcher.html).
    #[test]
    fn watchers_group_without_activation() {
        let mut g = Groups::default();
        g.add(1);
        g.add(2);
        g.add(3);
        assert_eq!(g.shape(), [3]);
        assert_eq!(g.signal(), [3, 2, 1]);
        assert_eq!(g.stack.allowed_groups, 1);
    }

    /// Одна активация даёт одну новую группу; повтор без нового наблюдателя не копится
    /// (`next_user_interaction_creates_a_new_allowed_group_`, close_watcher.cc:119).
    #[test]
    fn activation_allows_one_group_each() {
        let mut g = Groups::default();
        g.stack.user_interaction();
        g.stack.user_interaction();
        assert_eq!(g.stack.allowed_groups, 2);
        g.add(1);
        g.add(2);
        g.add(3);
        assert_eq!(g.shape(), [1, 2]);
        g.stack.user_interaction();
        g.add(4);
        assert_eq!(g.shape(), [1, 2, 1]);
        assert_eq!(g.signal(), [4]);
        assert_eq!(g.stack.allowed_groups, 2);
        assert_eq!(g.signal(), [3, 2]);
        assert_eq!(g.stack.allowed_groups, 1);
        assert_eq!(g.signal(), [1]);
        assert_eq!(g.stack.allowed_groups, 1);
    }

    /// `CancelEventCanBeCancelable` (close_watcher.cc:154): групп меньше разрешённых и история
    /// активации кадра; отмена `cancel` её тратит — второй запрос уже неотменяем.
    #[test]
    fn cancel_cancelable_needs_spare_group_and_history() {
        let mut g = Groups::default();
        g.add(1);
        assert!(!g.stack.cancelable(g.groups.len()));
        g.stack.user_interaction();
        assert!(g.stack.cancelable(g.groups.len()));
        g.stack.consume_history();
        assert!(!g.stack.cancelable(g.groups.len()));
        g.stack.user_interaction();
        assert!(g.stack.history_active);
        assert_eq!(g.stack.allowed_groups, 2, "без нового наблюдателя новой группы нет");
        g.add(2);
        assert_eq!(g.shape(), [1, 1]);
        assert!(!g.stack.cancelable(g.groups.len()), "все разрешённые группы заняты");
    }

    /// Объединение `toggle` (HTML «queue a popover toggle event task», Blink
    /// html_dialog_element.cc:710): прежняя задача молчит, новое событие несёт прежний
    /// `oldState` (WPT html/semantics/popovers/popover-events.html, the-dialog-element/toggle-events.html).
    #[test]
    fn toggle_coalesces() {
        let mut t = Toggle::default();
        let first = t.queue(false, true);
        let second = t.queue(true, false);
        assert_eq!(t.take(first), None);
        assert_eq!(t.take(second), Some((false, false)));
        assert_eq!(t.take(second), None);
        let third = t.queue(false, true);
        assert_eq!(t.take(third), Some((false, true)));
    }

    /// Снятие атрибута `popover` (Blink `RemovePopoverData`): ожидающая задача не отменяется и не
    /// объединяется с новой (WPT html/semantics/popovers/popover-events.html, сверено с Chrome 157).
    #[test]
    fn toggle_detach() {
        let mut t = Toggle::default();
        let first = t.queue(true, false);
        t.detach();
        let second = t.queue(false, true);
        assert_eq!(t.take(second), Some((false, true)));
        assert_eq!(t.take(first), Some((true, false)));
        assert_eq!(t.take(first), None);
        // Отвязанная задача — последняя поставленная (WPT
        // popover-remove-attribute-during-focusing-steps.html, Blink `RemovePopoverData`).
        let third = t.queue(true, false);
        t.detach();
        assert_eq!(t.take(third), Some((true, false)));
        assert_eq!(t.take(third), None);
    }

    /// Порядок слоя (document.cc `AddToTopLayer`, `ActiveModalDialog`): повторный вход
    /// уходящего — в конец, активный модальный — последний неуходящий.
    #[test]
    fn top_layer_order() {
        assert_eq!(add_step(false, false), AddStep::Append);
        assert_eq!(add_step(true, false), AddStep::Keep);
        assert_eq!(add_step(true, true), AddStep::MoveToEnd);
        assert_eq!(last_active_modal(&[]), None);
        assert_eq!(last_active_modal(&[(true, false), (false, false)]), Some(0));
        assert_eq!(last_active_modal(&[(true, false), (true, true), (false, false)]), Some(0));
        assert_eq!(last_active_modal(&[(true, false), (true, false), (true, true)]), Some(1));
        assert_eq!(last_active_modal(&[(false, false), (true, true)]), None);
    }
    /// `InertSubtreesChanged` (html_dialog_element.cc:113): без смены — ничего; смена диалога на
    /// диалог — оба; появление или уход модального — корень документа.
    #[test]
    fn inert_recalc_targets() {
        assert_eq!(inert_recalc(true, true, true), InertRecalc::Unchanged);
        assert_eq!(inert_recalc(true, false, false), InertRecalc::Unchanged);
        assert_eq!(inert_recalc(false, true, true), InertRecalc::Dialogs);
        assert_eq!(inert_recalc(false, false, true), InertRecalc::Root);
        assert_eq!(inert_recalc(false, true, false), InertRecalc::Root);
    }

    /// `RemoveFinishedTopLayerElements` (document.cc:8761): уходят без стиля или с
    /// `overlay: none`; `overlay: auto` (держит переход `overlay ... allow-discrete`) — элемент остаётся в слое.
    #[test]
    fn pending_removal_waits_for_overlay() {
        assert!(removal_finished(None));
        assert!(removal_finished(Some(None)));
        assert!(removal_finished(Some(Some("none"))));
        assert!(!removal_finished(Some(Some("auto"))));
    }
}
