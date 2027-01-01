// Copyright (C) 2012 Google Inc. All rights reserved.
// Copyright 2024 The Chromium Authors
//
// Use of this source code is governed by the BSD-style license of the Chromium sources
// (third_party/chromium-data/LICENSE).
//
// Перенесено из Chromium 157.0.8103.78,
// third_party/blink/renderer/core/html/html_dialog_element.cc.

//! `<dialog>` (HTML «the dialog element»): `show`/`showModal`/`close`/`requestClose`, `closedby`,
//! список открытых диалогов документа (Blink `Document::AllOpenDialogs`), фокус, лёгкое закрытие,
//! `method=dialog` форм и команды кнопок `command`/`commandfor`. Верхний слой, инертность,
//! наблюдатель закрытия и события `beforetoggle`/`toggle` — [`crate::top_layer`].
//!
//! Команды и тип кнопки написаны по HTML Standard («button activation behavior», «command»);
//! ссылки на Blink у них — места сверки (html_element.cc и html_button_element.cc под LGPL не
//! переносятся, ADR 010, ADR 040). Выключенные в 157 `DialogNewFocusBehavior`,
//! `DialogCloseWhenOpenRemoved`, `HTMLCommandActionsV2` и `HTMLCommandForScrollCommands` не
//! воспроизводятся.

use crate::console_source::ConsoleSource;
use crate::events::{self, Event, EventKind, Target};
use crate::node::{self, Node, dom_err};
use crate::popover::{self, Action};
use crate::top_layer::{self, Client, Reason};
use crate::{flat_tree, focus, forms, shadow};
use html5ever::ns;
use std::cell::Cell;
use untra_js::{Fallible, Gc, GcCell, Member, MemberVec, Scope, Trace};

thread_local! {
    /// В потоке создавался `<dialog>`: вставка поддерева ищет в нём открытые диалоги.
    static SEEN: Cell<bool> = const { Cell::new(false) };
}

/// Состояние элемента, не относящееся к GC.
struct State {
    /// Blink `is_closing_`: шаги смены `open` внутри [`close`] не выполняются.
    closing: bool,
    return_value: String,
    /// Blink `request_close_return_value_`: сначала пустая строка; `requestClose()` без аргумента
    /// ставит `None` (`returnValue` не меняется); закрытие поле не сбрасывает.
    request_value: Option<String>,
    /// У `<button>` с неверным `type` сняты `command`/`commandfor`: тип остаётся `button` до
    /// смены `type`.
    sticky_button: bool,
}

impl Default for State {
    fn default() -> State {
        State { closing: false, return_value: String::new(), request_value: Some(String::new()), sticky_button: false }
    }
}

/// Диалог, документ и кнопка с командой: каждый узел пользуется своей частью.
#[derive(Trace)]
pub(crate) struct Data {
    /// Документ: открытые диалоги в порядке открытия.
    open: MemberVec<Node>,
    #[no_trace]
    st: GcCell<State>,
    /// Blink `request_close_source_element_`.
    request_source: Member<Node>,
    /// Blink `previously_focused_element_`; у всплывающего элемента — своё.
    previously_focused: Member<Node>,
}

fn data<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Data>> {
    top_layer::dialog(cx, n)
}

fn ensure<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Gc<'s, Data> {
    if let Some(d) = data(cx, n) {
        return d;
    }
    let d = Gc::new(
        cx,
        Data {
            open: MemberVec::new(),
            st: GcCell::new(State::default()),
            request_source: Member::empty(),
            previously_focused: Member::empty(),
        },
    );
    top_layer::set_dialog(cx, n, d);
    d
}

fn is_dialog(n: Gc<'_, Node>) -> bool {
    n.is_html_element("dialog")
}

/// Blink `IsOpen`.
fn is_open<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.with_attribute(cx, "open", |v| v.is_some())
}

/// Blink `Document::IsActive`: документ показан в своём окне.
fn active_document<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    node::doc_of(cx, el).is_some_and(|d| node::window_of(cx, d).is_some())
}

/// Blink `IsOpenAndActive`.
fn is_open_and_active<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    is_open(cx, el) && shadow::is_connected(cx, el) && active_document(cx, el)
}

fn same<'s>(a: Option<Gc<'s, Node>>, b: Option<Gc<'s, Node>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

// --- список открытых диалогов ---

fn list_add<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(doc) = node::doc_of(cx, el) else { return };
    list_erase(cx, doc, el);
    ensure(cx, doc).open.push(cx, el);
}

fn list_erase<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, el: Gc<'s, Node>) {
    let Some(d) = data(cx, doc) else { return };
    let at = (0..d.open.len(cx)).find(|&i| d.open.get(cx, i).is_some_and(|x| Gc::ptr_eq(x, el)));
    if let Some(i) = at {
        d.open.remove(cx, i);
    }
}

fn topmost<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let d = data(cx, doc)?;
    let n = d.open.len(cx);
    d.open.get(cx, n.checked_sub(1)?)
}

// --- closedby и наблюдатель закрытия ---

/// Blink `ClosedByState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClosedBy {
    Any,
    CloseRequest,
    None,
}

impl ClosedBy {
    /// Неверное значение и его отсутствие — `closerequest` у модального диалога, иначе `none`.
    fn parse(v: Option<&str>, modal: bool) -> ClosedBy {
        match v {
            Some(v) if v.eq_ignore_ascii_case("any") => ClosedBy::Any,
            Some(v) if v.eq_ignore_ascii_case("none") => ClosedBy::None,
            Some(v) if v.eq_ignore_ascii_case("closerequest") => ClosedBy::CloseRequest,
            _ if modal => ClosedBy::CloseRequest,
            _ => ClosedBy::None,
        }
    }
}

fn closed_by<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> ClosedBy {
    let modal = top_layer::is_modal(cx, el);
    el.with_attribute(cx, "closedby", |v| ClosedBy::parse(v, modal))
}

/// Blink `SetCloseWatcherEnabledState`.
fn update_watcher<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if is_open_and_active(cx, el) {
        let on = closed_by(cx, el) != ClosedBy::None;
        top_layer::set_watcher_enabled(cx, el, Reason::Dialog, on);
    }
}

/// Диалог с `open` подключён (Blink `AllOpenDialogs().insert` и `CreateCloseWatcher`).
fn opened<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    list_add(cx, el);
    top_layer::create_watcher(cx, el, Reason::Dialog, Client { cancel: watcher_cancel, close: watcher_close });
    update_watcher(cx, el);
}

/// Blink `CloseWatcherFiredCancel`.
fn watcher_cancel<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, cancelable: bool) -> bool {
    let init = untra_bindings::EventInit { bubbles: false, cancelable, composed: false };
    let e = Event::new(cx, EventKind::Event, "cancel".into(), &init, true);
    events::dispatch(cx, Target::Node(el), e, None)
}

/// Blink `CloseWatcherFiredClose`.
fn watcher_close<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let d = ensure(cx, el);
    let value = d.st.with(cx, |s| s.request_value.clone());
    let source = d.request_source.get(cx);
    close(cx, el, value, source);
    d.request_source.set(cx, None);
}

/// Blink `RequestCloseInternal`.
fn request_close<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: Option<String>, source: Option<Gc<'s, Node>>) {
    if !is_open_and_active(cx, el) {
        return;
    }
    top_layer::set_watcher_enabled(cx, el, Reason::Dialog, true);
    let d = ensure(cx, el);
    d.st.with(cx, |s| s.request_value = value);
    d.request_source.set(cx, source);
    top_layer::request_close(cx, el, Reason::Dialog, true);
    update_watcher(cx, el);
}

// --- закрытие ---

/// HTML «close the dialog» (Blink `HTMLDialogElement::close`): `value` — новое `returnValue`,
/// `source` — кнопка с командой.
fn close<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: Option<String>, source: Option<Gc<'s, Node>>) {
    let d = ensure(cx, el);
    if d.st.with(cx, |s| std::mem::replace(&mut s.closing, true)) {
        return;
    }
    let closed = close_steps(cx, el, value, source);
    d.st.with(cx, |s| s.closing = false);
    let Some(was_modal) = closed else { return };
    // Фокус — последним: его событие может изменить элемент.
    let Some(prev) = d.previously_focused.get(cx) else { return };
    d.previously_focused.set(cx, None);
    if was_modal || top_layer::has_focus_within(cx, el) {
        top_layer::focus_without_scroll(cx, prev);
    }
}

/// Возврат — диалог был модальным; `None` — закрывать нечего.
fn close_steps<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    value: Option<String>,
    source: Option<Gc<'s, Node>>,
) -> Option<bool> {
    if !is_open(cx, el) {
        return None;
    }
    toggle_events(cx, el, false, source, false);
    if !is_open(cx, el) {
        return None;
    }
    <Node as untra_bindings::ContentAttributes>::remove_content_attribute(el, cx, "open");
    let was_modal = top_layer::is_modal(cx, el);
    top_layer::set_modal(cx, el, false);
    let doc = node::doc_of(cx, el);
    if let Some(doc) = doc {
        list_erase(cx, doc, el);
    }
    // Немодальный диалог в слое — открытый всплывающий элемент, он там и остаётся.
    if was_modal {
        top_layer::schedule_for_removal(cx, el, Reason::Dialog);
    }
    if let Some(v) = value {
        ensure(cx, el).st.with(cx, |s| s.return_value = v);
    }
    // Blink `ScheduleCloseEvent`: в очереди событий кадра.
    if let Some(w) = doc.and_then(|d| node::window_of(cx, d)) {
        let init = untra_bindings::EventInit { bubbles: false, cancelable: false, composed: false };
        let e = Event::new(cx, EventKind::Event, "close".into(), &init, true);
        e.set_node_target(cx, el);
        crate::rendering::enqueue_animation_event(cx, w, e);
    }
    top_layer::destroy(cx, el, Reason::Dialog);
    Some(was_modal)
}

/// Blink `DispatchToggleEvents`: `beforetoggle`, затем задача `toggle`. Возврат — продолжать.
fn toggle_events<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    opening: bool,
    source: Option<Gc<'s, Node>>,
    as_modal: bool,
) -> bool {
    if !top_layer::fire_beforetoggle(cx, el, opening, source) {
        return false;
    }
    if opening
        && (is_open(cx, el) || (as_modal && (!shadow::is_connected(cx, el) || popover::open(cx, el))))
    {
        return false;
    }
    top_layer::queue_toggle(cx, el, Reason::Dialog, !opening, opening, source);
    true
}

// --- показ ---

fn set_open<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    crate::element::set_attr_value(cx, el, node::plain_name("open"), String::new());
}

/// Всплывающие элементы вне предков диалога скрываются, затем шаги фокуса.
fn hide_popovers_and_focus<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if let Some(doc) = node::doc_of(cx, el) {
        let until = popover::topmost_ancestor(cx, el, doc, None);
        popover::hide_all_until(cx, until, doc, false, true);
    }
    focus_on_show(cx, el);
}

/// Blink `HTMLDialogElement::show`.
fn show<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Fallible<()> {
    if is_open(cx, el) {
        if top_layer::is_modal(cx, el) {
            return Err(dom_err(
                "InvalidStateError",
                "The dialog is already open as a modal dialog, and therefore cannot be opened as a non-modal dialog.",
            ));
        }
        return Ok(());
    }
    if toggle_events(cx, el, true, None, false) {
        set_open(cx, el);
        hide_popovers_and_focus(cx, el);
    }
    Ok(())
}

/// Blink `HTMLDialogElement::showModal`.
fn show_modal<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, source: Option<Gc<'s, Node>>) -> Fallible<()> {
    let invalid = |msg: &str| Err(dom_err("InvalidStateError", msg));
    if is_open(cx, el) {
        if !top_layer::is_modal(cx, el) {
            return invalid(
                "The dialog is already open as a non-modal dialog, and therefore cannot be opened as a modal dialog.",
            );
        }
        return Ok(());
    }
    if !shadow::is_connected(cx, el) {
        return invalid("The element is not in a Document.");
    }
    if popover::open(cx, el) {
        return invalid("The dialog is already open as a Popover, and therefore cannot be opened as a modal dialog.");
    }
    if !active_document(cx, el) {
        return invalid("Invalid for dialogs within documents that are not fully active.");
    }
    if !toggle_events(cx, el, true, source, true) {
        return Ok(());
    }
    top_layer::add(cx, el);
    top_layer::set_modal(cx, el, true);
    set_open(cx, el);
    // Наблюдатель создан шагами смены `open`, когда `closedby` уже видит модальность; обработчик
    // реакции на атрибут мог её сменить.
    update_watcher(cx, el);
    hide_popovers_and_focus(cx, el);
    Ok(())
}

/// Элемент после `n` вне его поддерева (Blink `FlatTreeTraversal::NextSkippingChildren`).
fn next_skipping_children<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = n;
    while !Gc::ptr_eq(cur, root) {
        if let Some(s) = flat_tree::next_sibling(cx, cur) {
            return Some(s);
        }
        cur = flat_tree::parent(cx, cur)?;
    }
    None
}

/// Blink `SetFocusForDialogLegacy`: первый фокусируемый с `autofocus`, иначе первый
/// фокусируемый (внутрь вложенных диалогов обход не входит), иначе сам диалог.
fn focus_on_show<'s>(cx: &mut Scope<'s, '_>, dialog: Gc<'s, Node>) {
    if !shadow::is_connected(cx, dialog) {
        return;
    }
    let Some(doc) = node::doc_of(cx, dialog) else { return };
    remember_focus(cx, dialog);
    let mut control = None;
    let mut cur = flat_tree::first_child(cx, dialog);
    while let Some(n) = cur {
        if n.is_element() {
            let autofocus = popover::autofocusable(cx, n);
            if (autofocus || control.is_none()) && focus::focusable_by_layout(cx, n) {
                control = Some(n);
                if autofocus {
                    break;
                }
            }
        }
        cur = if is_dialog(n) { next_skipping_children(cx, n, dialog) } else { flat_tree::next(cx, n, dialog) };
    }
    let control = control.unwrap_or(dialog);
    if focus::focusable_by_layout(cx, control) {
        focus::focus_as(cx, control, crate::user_state::FocusType::Script);
    } else {
        focus::clear_focused(cx, doc);
    }
}

/// Запоминает элемент в фокусе для возврата при закрытии диалога.
pub(crate) fn remember_focus<'s>(cx: &mut Scope<'s, '_>, dialog: Gc<'s, Node>) {
    let focused = node::doc_of(cx, dialog).and_then(|d| focus::active_element(cx, d));
    ensure(cx, dialog).previously_focused.set(cx, focused);
}

// --- точки вызова: дерево и атрибуты ---

/// Элемент создан.
pub(crate) fn element_created(name: &html5ever::QualName) {
    if &*name.local == "dialog" && name.ns == ns!(html) {
        SEEN.set(true);
    }
}

/// `child` вставлен (Blink `HTMLDialogElement::InsertedInto` у открытых диалогов поддерева).
pub(crate) fn inserted<'s>(cx: &mut Scope<'s, '_>, child: Gc<'s, Node>) {
    if !SEEN.get() || !shadow::is_connected(cx, child) {
        return;
    }
    let mut cur = Some(child);
    while let Some(n) = cur {
        if is_dialog(n) && is_open(cx, n) {
            opened(cx, n);
        }
        cur = shadow::next_including(cx, n, child);
    }
}

/// Из документа `doc` удалено поддерево (Blink `HTMLDialogElement::RemovedFrom`): список
/// открытых; слой, модальность и наблюдатели снимает [`top_layer::removed`].
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let Some(d) = data(cx, doc) else { return };
    for i in (0..d.open.len(cx)).rev() {
        if d.open.get(cx, i).is_some_and(|el| !shadow::is_connected(cx, el)) {
            d.open.remove(cx, i);
        }
    }
}

/// Прежнее значение нужно [`attr_changed`].
pub(crate) fn watches<'s>(el: Gc<'s, Node>, name: &html5ever::QualName) -> bool {
    name.ns == ns!()
        && match &*name.local {
            "open" | "closedby" => is_dialog(el),
            "type" | "command" | "commandfor" => el.is_html_element("button"),
            _ => false,
        }
}

/// Смена атрибута, для которого [`watches`]; `old` — прежнее значение.
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str, old: Option<&str>) {
    match name {
        "open" => open_changed(cx, el, old),
        "closedby" => update_watcher(cx, el),
        "type" => {
            if el.with_attribute(cx, "type", |v| v != old)
                && let Some(d) = data(cx, el)
            {
                d.st.with(cx, |s| s.sticky_button = false);
            }
        }
        _ => {
            if old.is_some() && !el.with_attribute(cx, name, |v| v.is_some()) && explicit_type(cx, el).is_none() {
                ensure(cx, el).st.with(cx, |s| s.sticky_button = true);
            }
        }
    }
}

/// Blink `HTMLDialogElement::ParseAttribute`, `open`: снят не из [`close`] — диалог остаётся в
/// слое и модальным, но не в списке открытых.
fn open_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, old: Option<&str>) {
    if data(cx, el).is_some_and(|d| d.st.with(cx, |s| s.closing)) {
        return;
    }
    if !is_open(cx, el) {
        if let Some(doc) = node::doc_of(cx, el) {
            list_erase(cx, doc, el);
        }
        top_layer::destroy(cx, el, Reason::Dialog);
    } else if old.is_none() && shadow::is_connected(cx, el) {
        opened(cx, el);
    }
}

// --- лёгкое закрытие ---

/// Blink `FindNearestDialog`: `None` и у нажатия на `::backdrop` модального диалога — его цель
/// сам диалог, а точка вне его прямоугольника.
fn nearest_dialog<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, at: (f64, f64)) -> Option<Gc<'s, Node>> {
    if is_dialog(target) && is_open_and_active(cx, target) && top_layer::is_modal(cx, target) {
        let r = crate::style::element_layout(cx, target, |l, _, s, i| l.bounding_client_rect(s, i)).unwrap_or_default();
        let [x, y, w, h] = crate::geometry::rect_values(r);
        if !((x..x + w).contains(&at.0) && (y..y + h).contains(&at.1)) {
            return None;
        }
    }
    let mut cur = Some(target);
    while let Some(n) = cur {
        if is_dialog(n) && is_open_and_active(cx, n) {
            return Some(n);
        }
        cur = flat_tree::parent(cx, n);
    }
    None
}

/// Blink `HandleDialogLightDismissForClick`: цели нажатия и отпускания с точками клиента.
pub(crate) fn light_dismiss_for_click<'s>(
    cx: &mut Scope<'s, '_>,
    down: (Gc<'s, Node>, (f64, f64)),
    up: (Gc<'s, Node>, (f64, f64)),
) {
    let Some(doc) = node::doc_of(cx, down.0) else { return };
    if topmost(cx, doc).is_none() {
        return;
    }
    let d = nearest_dialog(cx, down.0, down.1);
    let u = nearest_dialog(cx, up.0, up.1);
    let Some(top) = topmost(cx, doc) else { return };
    if same(d, u) && !same(d, Some(top)) && closed_by(cx, top) == ClosedBy::Any {
        request_close(cx, top, None, None);
    }
}

// --- method=dialog ---

/// Отправка формы с методом `dialog` (HTML «submit», шаг `method` = `dialog`; Blink
/// `HTMLFormElement::SubmitDialog`): закрывает ближайший диалог-предок. Возврат — метод
/// `dialog`, обычной отправки нет.
pub(crate) fn submit_form<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, submitter: Option<Gc<'s, Node>>) -> bool {
    let is_dialog_method = |v: Option<&str>| v.map(|v| v.eq_ignore_ascii_case("dialog"));
    let by_submitter = submitter
        .filter(|s| s.is_html_element("input") || s.is_html_element("button"))
        .and_then(|s| s.with_attribute(cx, "formmethod", is_dialog_method));
    let method = match by_submitter {
        Some(m) => m,
        None => form.with_attribute(cx, "method", is_dialog_method).unwrap_or(false),
    };
    if !method {
        return false;
    }
    let st = forms::state(cx, form);
    if !shadow::is_connected(cx, form) || st.submitting || st.constructing_entries {
        return true;
    }
    let mut cur = form.parent(cx);
    while let Some(n) = cur {
        if is_dialog(n) {
            // Во время закрытия форма не отправляется повторно (Blink `is_submitting_`).
            forms::update(cx, form, |s| s.submitting = true);
            let value = submit_result(cx, submitter);
            close(cx, n, value, None);
            forms::update(cx, form, |s| s.submitting = false);
            break;
        }
        cur = n.parent(cx);
    }
    true
}

/// `returnValue` от отправителя (Blink `ResultForDialogSubmit`): `value`; у `image` — точка
/// нажатия (в Untra форма её не получает: «0,0»); без отправителя — пустая строка.
fn submit_result<'s>(cx: &mut Scope<'s, '_>, submitter: Option<Gc<'s, Node>>) -> Option<String> {
    let Some(s) = submitter else { return Some(String::new()) };
    if s.is_html_element("input") && forms::input_type(cx, s) == "image" {
        return Some("0,0".into());
    }
    s.attribute(cx, "value")
}

// --- тип кнопки и команды ---

/// Верное значение атрибута `type` кнопки.
fn explicit_type<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<&'static str> {
    el.with_attribute(cx, "type", |v| {
        let v = v?;
        ["submit", "reset", "button"].into_iter().find(|t| v.eq_ignore_ascii_case(t))
    })
}

fn has_command_attr<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    ["command", "commandfor"].into_iter().any(|a| el.with_attribute(cx, a, |v| v.is_some()))
}

/// Тип `<button>` (HTML «the button element», состояние «auto»): без верного `type` кнопка с
/// `command`/`commandfor` — `button`, иначе `submit`.
pub(crate) fn button_type<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> &'static str {
    if let Some(t) = explicit_type(cx, el) {
        return t;
    }
    let sticky = data(cx, el).is_some_and(|d| d.st.with(cx, |s| s.sticky_button));
    if sticky || has_command_attr(cx, el) { "button" } else { "submit" }
}

/// Команда кнопки (Blink `CommandEventType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// `--…`: только событие.
    Custom,
    Popover(Action),
    Close,
    RequestClose,
    ShowModal,
}

impl Command {
    fn parse(v: &str) -> Option<Command> {
        if v.starts_with("--") {
            return Some(Command::Custom);
        }
        Some(match v.to_ascii_lowercase().as_str() {
            "toggle-popover" => Command::Popover(Action::Toggle),
            "show-popover" => Command::Popover(Action::Show),
            "hide-popover" => Command::Popover(Action::Hide),
            "close" => Command::Close,
            "request-close" => Command::RequestClose,
            "show-modal" => Command::ShowModal,
            _ => return None,
        })
    }

    /// Команда действует на `target`: на любой элемент HTML — `*-popover`, на `dialog` — и его.
    fn valid_for(self, target: Gc<'_, Node>) -> bool {
        match self {
            Command::Custom => true,
            Command::Popover(_) => target.is_html_element_any_ns(),
            Command::Close | Command::RequestClose | Command::ShowModal => is_dialog(target),
        }
    }
}

/// Кнопка отправляет форму явным `type=submit`: команд у неё нет (Blink `CanBeCommandInvoker`).
fn form_submit_button<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.with_attribute(cx, "type", |v| v.is_some())
        && button_type(cx, el) == "submit"
        && forms::form_owner(cx, el).is_some()
}

/// Команда кнопки и её написание для страницы (Blink `HTMLElement::command`).
pub(crate) fn command_of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<(Command, String)> {
    if form_submit_button(cx, el) {
        return None;
    }
    let v = el.attribute(cx, "command")?;
    let c = Command::parse(&v)?;
    Some((c, if c == Command::Custom { v } else { v.to_ascii_lowercase() }))
}

/// Цель команд кнопки (Blink `HTMLElement::commandForElement`).
pub(crate) fn command_for<'s>(cx: &mut Scope<'s, '_>, button: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if !popover::in_tree_scope(cx, button)
        || crate::html_element::is_disabled_form_control(cx, button)
        || form_submit_button(cx, button)
    {
        return None;
    }
    let t = crate::attr_elements::element(cx, button, "commandfor")?;
    shadow::shadow_reference_target_or_self(cx, t)
}

fn console(level: &'static str, text: &str) {
    crate::websocket::console(level, ConsoleSource::Other, text.into());
}

/// Итог активации кнопки `<button>` до вызывателей `popovertarget`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activation {
    /// Форма отправлена или сброшена: `click` обработан.
    Form,
    /// Поведение кнопки выполнено, но `click` не помечен обработанным.
    Done,
    /// Дальше — `popovertarget`.
    Continue,
}

/// HTML «button activation behavior» (сверено с Blink `HandleButtonActivation`).
pub(crate) fn button_activation<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Activation {
    let in_form = forms::form_owner(cx, el).is_some() && !crate::html_element::is_disabled_form_control(cx, el);
    if in_form {
        let (kind, explicit, command) = (button_type(cx, el), explicit_type(cx, el), has_command_attr(cx, el));
        if command && explicit.is_none() {
            console(
                "warning",
                "Buttons associated with forms that include command or commandfor attributes are ambiguous, and \
                 require a type=button attribute. No action will be taken.",
            );
            return Activation::Done;
        }
        if command && kind == "submit" {
            console(
                "warning",
                "Buttons with an explicit type=submit will always submit a form, so command or commandfor \
                 attributes will be ignored.",
            );
        }
        if kind != "button" && forms::button_activation(cx, el) {
            if command && kind == "reset" {
                console(
                    "warning",
                    "Buttons with an explicit type=reset will always reset a form, so command or commandfor \
                     attributes will be ignored.",
                );
            }
            return Activation::Form;
        }
    }
    if run_command(cx, el) { Activation::Done } else { Activation::Continue }
}

/// Команда кнопки `el` (сверено с Blink `HandleCommandForActivation`): событие `command` у цели,
/// неотменённое — встроенное действие. Возврат — команда действительна.
fn run_command<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let Some(target) = command_for(cx, el) else { return false };
    let Some((command, name)) = command_of(cx, el) else { return false };
    if !command.valid_for(target) {
        return false;
    }
    if el.with_attribute(cx, "popovertarget", |v| v.is_some()) {
        console("warning", "popovertarget is ignored on elements with commandfor.");
    }
    let e = events::command_event(cx, &name, el);
    if events::dispatch(cx, Target::Node(target), e, None) {
        match command {
            Command::Custom => {}
            // У `dialog` без показа `*-popover` ничего больше не делает.
            Command::Popover(a) => {
                if !popover::run_command(cx, target, a, el) && is_dialog(target) {
                    refuse_on_popover(cx, target);
                }
            }
            _ => dialog_command(cx, target, command, el),
        }
    }
    true
}

/// Диалог открыт как всплывающий элемент: команды диалога не действуют.
fn refuse_on_popover<'s>(cx: &mut Scope<'s, '_>, dialog: Gc<'s, Node>) -> bool {
    let shown = popover::open(cx, dialog);
    if shown {
        console("error", "Dialog commands are ignored on open popovers.");
    }
    shown
}

/// Blink `HTMLDialogElement::HandleCommandInternal`.
fn dialog_command<'s>(cx: &mut Scope<'s, '_>, dialog: Gc<'s, Node>, command: Command, button: Gc<'s, Node>) {
    if refuse_on_popover(cx, dialog) {
        return;
    }
    let open = is_open_and_active(cx, dialog);
    match command {
        Command::Close if open => {
            let value = button.attribute(cx, "value");
            close(cx, dialog, value, Some(button));
        }
        Command::RequestClose if open => {
            let value = button.attribute(cx, "value");
            request_close(cx, dialog, value, Some(button));
        }
        Command::ShowModal if !open && shadow::is_connected(cx, dialog) => {
            let _ = show_modal(cx, dialog, Some(button));
        }
        Command::Close => console("warning", "A command attempted to close an already closed Dialog"),
        Command::RequestClose => {
            console("warning", "A command attempted to request to close an already closed Dialog");
        }
        Command::ShowModal => console("warning", "A command attempted to open an already open Dialog as a modal"),
        Command::Custom | Command::Popover(_) => {}
    }
}

// --- методы `HTMLDialogElement` ---

impl untra_bindings::HTMLDialogElementMethods<crate::Dom> for Node {
    fn return_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        data(cx, this).map(|d| d.st.with(cx, |s| s.return_value.clone())).unwrap_or_default()
    }

    fn set_return_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        ensure(cx, this).st.with(cx, |s| s.return_value = value);
    }

    fn closed_by<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        match closed_by(cx, this) {
            ClosedBy::Any => "any",
            ClosedBy::CloseRequest => "closerequest",
            ClosedBy::None => "none",
        }
        .into()
    }

    fn set_closed_by<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::element::set_attr_value(cx, this, node::plain_name("closedby"), value);
    }

    fn show<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        show(cx, this)
    }

    fn show_modal<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        show_modal(cx, this, None)
    }

    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, return_value: Option<String>) {
        close(cx, this, return_value, None);
    }

    fn request_close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, return_value: Option<String>) -> Fallible<()> {
        request_close(cx, this, return_value, None);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, ClosedBy, Command};

    /// Снято с Chrome 157: регистр не важен, неверное значение — по модальности.
    #[test]
    fn closed_by_states() {
        assert_eq!(ClosedBy::parse(Some("ANY"), false), ClosedBy::Any);
        assert_eq!(ClosedBy::parse(Some("CloseRequest"), false), ClosedBy::CloseRequest);
        assert_eq!(ClosedBy::parse(Some("none"), true), ClosedBy::None);
        assert_eq!(ClosedBy::parse(Some("bogus"), false), ClosedBy::None);
        assert_eq!(ClosedBy::parse(Some(""), true), ClosedBy::CloseRequest);
        assert_eq!(ClosedBy::parse(None, true), ClosedBy::CloseRequest);
        assert_eq!(ClosedBy::parse(None, false), ClosedBy::None);
    }

    /// Снято с Chrome 157: без пробелов по краям; выключенные в 157 команды неизвестны.
    #[test]
    fn command_keywords() {
        assert_eq!(Command::parse("--Foo"), Some(Command::Custom));
        assert_eq!(Command::parse("--"), Some(Command::Custom));
        assert_eq!(Command::parse("SHOW-Modal"), Some(Command::ShowModal));
        assert_eq!(Command::parse("request-close"), Some(Command::RequestClose));
        assert_eq!(Command::parse("close"), Some(Command::Close));
        assert_eq!(Command::parse("Toggle-Popover"), Some(Command::Popover(Action::Toggle)));
        for v in ["", " close", "open", "foo", "toggle-fullscreen", "scroll-up", "toggle-overscroll"] {
            assert_eq!(Command::parse(v), None, "{v}");
        }
    }
}
