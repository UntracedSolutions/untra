//! Popover API (HTML Standard «the popover attribute»): `showPopover`/`hidePopover`/
//! `togglePopover`, стеки `auto` и `hint` документа, лёгкое закрытие щелчком, вызыватели
//! `popovertarget`, `beforetoggle`/`toggle`. Поведение — Chrome 157 (сверено с Blink
//! `HTMLElement::ShowPopoverInternal`/`HidePopoverInternal`/`HideAllPopoversUntil`,
//! `HTMLFormControlElement::HandlePopoverTriggering`; включены `PopoverHintNewBehavior`,
//! `PopoverHintNestedShowException`, `LightDismissFromClick`, `CleanUpActivationBehavior`,
//! `ShadowRootReferenceTarget`). Код написан по алгоритмам стандарта, ссылки на Blink — места
//! сверки (html_element.cc под LGPL не переносится, ADR 010, ADR 040).
//!
//! Тип всплывающего элемента выводится из атрибута `popover`; на время смены атрибута у
//! показанного элемента действует прежний тип (Blink `PopoverData::type` до
//! `UpdatePopoverAttribute`). Показ, слой и события — через [`crate::top_layer`].

use crate::node::{self, Node, dom_err};
use crate::top_layer::{self, Client, Reason};
use crate::user_state::FocusType;
use html5ever::ns;
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, GcCell, Member, MemberVec, Root, Scope, Trace};

/// Хвост сообщений о проверке после `beforetoggle` (Blink `IsPopoverReady`,
/// `include_event_handler_text`).
const HANDLER_TEXT: &str =
    " This might have been the result of the \"beforetoggle\" event handler changing the state of this popover.";

/// Тип всплывающего элемента (Blink `PopoverValueType` без `kNone`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Auto,
    Hint,
    Manual,
}

/// Значение атрибута `popover` → тип (HTML «popover attribute» с неверным значением как
/// `manual`; Blink `GetPopoverTypeFromAttributeValue`).
fn kind_of(value: Option<&str>) -> Option<Kind> {
    let v = value?;
    Some(if v.is_empty() || v.eq_ignore_ascii_case("auto") {
        Kind::Auto
    } else if v.eq_ignore_ascii_case("hint") {
        Kind::Hint
    } else {
        Kind::Manual
    })
}

/// Действие проверки готовности (Blink `PopoverTriggerAction`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Show,
    Hide,
    Toggle,
}

/// Стек документа.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Which {
    Auto,
    Hint,
}

#[derive(Clone, Copy, Default)]
struct State {
    /// Тип на время смены атрибута: `Some(t)` — действует `t`, а не атрибут.
    held: Option<Option<Kind>>,
    /// Blink `PopoverData::hiding_this_popover`.
    hiding: bool,
    /// Документ: идёт показ (Blink `Document::PopoverShowing`).
    showing: bool,
    /// Документ: вложенность скрытий (Blink `PopoverHidingNestingCount`).
    hiding_nesting: u32,
    /// Документ: идут шаги удаления (Blink `HTMLElement::RemovedFrom` — элемент ещё подключён).
    removing: u32,
}

/// Состояние элемента и документа.
#[derive(Trace)]
pub(crate) struct Data {
    #[no_trace]
    st: GcCell<State>,
    /// Blink `PopoverData::invoker`.
    invoker: Member<Node>,
    /// Документ: `PopoverAutoStack`, `PopoverHintStack`, `PopoverHintStackParent`.
    auto_stack: MemberVec<Node>,
    hint_stack: MemberVec<Node>,
    hint_parent: Member<Node>,
}

fn get<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Data>> {
    top_layer::popover(cx, n)
}

fn ensure<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Gc<'s, Data> {
    if let Some(d) = get(cx, n) {
        return d;
    }
    let d = Gc::new(
        cx,
        Data {
            st: GcCell::new(State::default()),
            invoker: Member::empty(),
            auto_stack: MemberVec::new(),
            hint_stack: MemberVec::new(),
            hint_parent: Member::empty(),
        },
    );
    top_layer::set_popover(cx, n, d);
    d
}

fn state<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> State {
    get(cx, n).map(|d| d.st.get(cx)).unwrap_or_default()
}

fn update<'s, R>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, f: impl FnOnce(&mut State) -> R) -> R {
    let d = ensure(cx, n);
    d.st.with(cx, f)
}

fn same<'s>(a: Option<Gc<'s, Node>>, b: Option<Gc<'s, Node>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

// --- тип и состояние ---

/// Blink `HTMLElement::PopoverType`: `None` — не всплывающий элемент.
pub(crate) fn kind<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Kind> {
    if !el.is_html_element_any_ns() {
        return None;
    }
    if let Some(held) = state(cx, el).held {
        return held;
    }
    el.with_attribute(cx, "popover", kind_of)
}

/// Blink `HTMLElement::popoverOpen` (`:popover-open`): тип — с учётом смены атрибута.
pub(crate) fn open<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    kind(cx, el).is_some() && top_layer::popover_showing(cx, el)
}

fn set_invoker<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, invoker: Option<Gc<'s, Node>>) {
    if invoker.is_none() && get(cx, el).is_none() {
        return;
    }
    ensure(cx, el).invoker.set(cx, invoker);
}

// --- стеки документа ---

fn stack(d: &Data, w: Which) -> &MemberVec<Node> {
    match w {
        Which::Auto => &d.auto_stack,
        Which::Hint => &d.hint_stack,
    }
}

fn find<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, w: Which, el: Gc<'s, Node>) -> Option<usize> {
    let d = get(cx, doc)?;
    let s = stack(&d, w);
    (0..s.len(cx)).find(|&i| s.get(cx, i).is_some_and(|x| Gc::ptr_eq(x, el)))
}

fn contains<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, w: Which, el: Option<Gc<'s, Node>>) -> bool {
    el.is_some_and(|el| find(cx, doc, w, el).is_some())
}

fn len<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, w: Which) -> usize {
    get(cx, doc).map_or(0, |d| stack(&d, w).len(cx))
}

fn last<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, w: Which) -> Option<Gc<'s, Node>> {
    let d = get(cx, doc)?;
    let s = stack(&d, w);
    s.get(cx, s.len(cx).checked_sub(1)?)
}

fn at<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, w: Which, i: usize) -> Option<Gc<'s, Node>> {
    let d = get(cx, doc)?;
    stack(&d, w).get(cx, i)
}

fn push<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, w: Which, el: Gc<'s, Node>) {
    let d = ensure(cx, doc);
    stack(&d, w).push(cx, el);
}

fn erase<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, w: Which, el: Gc<'s, Node>) {
    if let (Some(i), Some(d)) = (find(cx, doc, w, el), get(cx, doc)) {
        stack(&d, w).remove(cx, i);
    }
}

fn hint_parent<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    get(cx, doc)?.hint_parent.get(cx)
}

fn set_hint_parent<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, p: Option<Gc<'s, Node>>) {
    if p.is_none() && get(cx, doc).is_none() {
        return;
    }
    ensure(cx, doc).hint_parent.set(cx, p);
}

/// Номер вершины выше `endpoint`, последней к скрытию (Blink `find_last_to_hide` в
/// `HideAllPopoversUntil`): `None` — `endpoint` на вершине или его нет.
fn last_to_hide(len: usize, endpoint: Option<usize>) -> Option<usize> {
    let e = endpoint?;
    (e + 1 < len).then_some(e + 1)
}

/// Позиция для сравнения в `FindTopmostRelatedPopover`: `hint` выше всех `auto`, 0 — вне стеков.
fn related_position(auto_pos: Option<usize>, hint_pos: Option<usize>, auto_len: usize) -> usize {
    match (hint_pos, auto_pos) {
        (Some(h), _) => h + auto_len + 1,
        (None, Some(a)) => a + 1,
        (None, None) => 0,
    }
}

// --- проверка готовности ---

/// Исключение проверки: имя `DOMException` и сообщение.
type Exc = (&'static str, String);

fn throw(e: Exc) -> Error {
    dom_err(e.0, e.1)
}

/// Blink `HTMLElement::IsPopoverReady`: `Ok(true)` — готов; `Ok(false)` — нет, без исключения;
/// `Err` — нет, с исключением (вызывающий без `ExceptionState` его отбрасывает).
fn ready<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    action: Action,
    handler_text: bool,
    expected: Option<Gc<'s, Node>>,
) -> Result<bool, Exc> {
    let err = |name: &'static str, msg: &str| -> Result<bool, Exc> {
        Err((name, if handler_text { format!("{msg}{HANDLER_TEXT}") } else { msg.to_string() }))
    };
    if kind(cx, el).is_none() {
        return err("NotSupportedError", "Not supported on elements that are not popovers.");
    }
    let Some(doc) = node::doc_of(cx, el) else { return Ok(false) };
    if node::window_of(cx, doc).is_none() {
        return err("InvalidStateError", "Invalid for popovers within documents that are not fully active.");
    }
    let showing = top_layer::popover_showing(cx, el);
    if (action == Action::Show && showing) || (action == Action::Hide && !showing) {
        return Ok(false);
    }
    let ds = state(cx, doc);
    if ds.removing == 0 && !crate::shadow::is_connected(cx, el) {
        return err("InvalidStateError", "Invalid on disconnected popover elements.");
    }
    if expected.is_some_and(|e| !Gc::ptr_eq(e, doc)) {
        return err("InvalidStateError", "Invalid when the document changes while showing or hiding a popover element.");
    }
    if action == Action::Show && el.is_html_element("dialog") && top_layer::is_modal(cx, el) {
        return err(
            "InvalidStateError",
            "The dialog is already open as a dialog, and therefore cannot be opened as a popover.",
        );
    }
    if expected.is_none() && action == Action::Show && (ds.showing || ds.hiding_nesting > 0) {
        return err("InvalidStateError", "Invalid to show a popover during another show operation");
    }
    Ok(true)
}

/// Итог проверки для шагов: `None` — продолжать, `Some(r)` — выйти с `r`.
fn stop(r: Result<bool, Exc>) -> Option<Fallible<()>> {
    match r {
        Ok(true) => None,
        Ok(false) => Some(Ok(())),
        Err(e) => Some(Err(throw(e))),
    }
}

macro_rules! check {
    ($e:expr) => {
        if let Some(r) = stop($e) {
            return r;
        }
    };
}

// --- предки ---

/// Blink `NearestOpenPopover` (`NearestMatchingAncestor` без `kExclusive` и ручных): от `node`
/// вверх по плоскому дереву.
fn nearest_open_popover<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = Some(node);
    while let Some(n) = cur {
        if open(cx, n) && kind(cx, n) != Some(Kind::Manual) {
            return Some(n);
        }
        cur = crate::flat_tree::parent(cx, n);
    }
    None
}

/// Цель-всплывающий элемент вызывателя `n` (кандидат Blink `NearestTargetPopoverForInvoker`):
/// `commandfor` кнопки, иначе `popovertarget` элемента управления.
fn invoker_target<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if n.is_html_element("button")
        && let Some(t) = crate::html_dialog::command_for(cx, n)
        && t.is_html_element_any_ns()
        && kind(cx, t).is_some()
    {
        return Some(t);
    }
    target_of(cx, n).map(|(t, _)| t)
}

/// Blink `NearestTargetPopoverForInvoker`.
fn nearest_invoker_popover<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = Some(node);
    while let Some(n) = cur {
        if let Some(t) = invoker_target(cx, n)
            && open(cx, t)
            && kind(cx, t) != Some(Kind::Manual)
        {
            return Some(t);
        }
        cur = crate::flat_tree::parent(cx, n);
    }
    None
}

/// Blink `FindTopmostPopoverAncestor` (`PopoverHintNewBehavior`): из открытых предков `el` по
/// плоскому дереву и предков вызывателя — самый верхний в стеках (`auto`, затем `hint`).
pub(crate) fn topmost_ancestor<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    doc: Gc<'s, Node>,
    invoker: Option<Gc<'s, Node>>,
) -> Option<Gc<'s, Node>> {
    let auto_len = len(cx, doc, Which::Auto);
    let parent = crate::flat_tree::parent(cx, el).filter(|p| p.is_element());
    let mut best: Option<(usize, Gc<'s, Node>)> = None;
    for start in [parent, invoker].into_iter().flatten() {
        let Some(c) = nearest_open_popover(cx, start) else { continue };
        let pos = match (find(cx, doc, Which::Auto, c), find(cx, doc, Which::Hint, c)) {
            (Some(a), _) => a,
            (None, Some(h)) => auto_len + h,
            (None, None) => continue,
        };
        if best.is_none_or(|(b, _)| b < pos) {
            best = Some((pos, c));
        }
    }
    best.map(|(_, c)| c)
}

/// Blink `FindTopmostRelatedPopover`.
fn topmost_related<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let doc = node::doc_of(cx, node)?;
    let direct = nearest_open_popover(cx, node);
    let Some(inv) = nearest_invoker_popover(cx, node) else { return direct };
    let auto_len = len(cx, doc, Which::Auto);
    let pos = |cx: &mut Scope<'s, '_>, p: Option<Gc<'s, Node>>| match p {
        Some(p) => related_position(find(cx, doc, Which::Auto, p), find(cx, doc, Which::Hint, p), auto_len),
        None => 0,
    };
    if pos(cx, direct) > pos(cx, Some(inv)) { direct } else { Some(inv) }
}

// --- скрытие ---

/// Blink `CloseEntirePopoverStack`.
fn close_stack<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, w: Which, focus_previous: bool, fire: bool) {
    while let Some(top) = last(cx, doc, w) {
        let _ = hide_internal(cx, top, None, focus_previous, fire);
        // Вершина не снялась (документ потерял окно) — у Blink цикл бесконечен.
        if last(cx, doc, w).is_some_and(|t| Gc::ptr_eq(t, top)) {
            break;
        }
    }
}

/// `hide_stack_until` в Blink `HideAllPopoversUntil`.
fn hide_stack_until<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    endpoint: Gc<'s, Node>,
    w: Which,
    focus_previous: bool,
    fire: bool,
) {
    let Some(e) = find(cx, doc, w, endpoint) else {
        close_stack(cx, doc, w, focus_previous, fire);
        return;
    };
    let n = len(cx, doc, w);
    let Some(last_hide) = last_to_hide(n, Some(e)).and_then(|i| at(cx, doc, w, i)) else { return };
    while open(cx, last_hide) {
        let Some(top) = last(cx, doc, w) else { break };
        let _ = hide_internal(cx, top, None, focus_previous, fire);
        if last(cx, doc, w).is_some_and(|t| Gc::ptr_eq(t, top)) {
            break;
        }
    }
}

/// Blink `HideAllPopoversUntil` (`PopoverHintNewBehavior`): `endpoint` — `None` закрывает всё.
pub(crate) fn hide_all_until<'s>(
    cx: &mut Scope<'s, '_>,
    endpoint: Option<Gc<'s, Node>>,
    doc: Gc<'s, Node>,
    focus_previous: bool,
    fire: bool,
) {
    let Some(e) = endpoint else {
        close_stack(cx, doc, Which::Hint, focus_previous, fire);
        set_hint_parent(cx, doc, None);
        close_stack(cx, doc, Which::Auto, focus_previous, fire);
        return;
    };
    if !open(cx, e) {
        return;
    }
    if contains(cx, doc, Which::Hint, Some(e)) {
        hide_stack_until(cx, doc, e, Which::Hint, focus_previous, fire);
        if state(cx, doc).hiding_nesting == 0 {
            match hint_parent(cx, doc).filter(|p| find(cx, doc, Which::Auto, *p).is_some()) {
                Some(p) => hide_stack_until(cx, doc, p, Which::Auto, focus_previous, fire),
                None => close_stack(cx, doc, Which::Auto, focus_previous, fire),
            }
        }
        return;
    }
    if !contains(cx, doc, Which::Auto, Some(e)) {
        return;
    }
    if state(cx, doc).hiding_nesting == 0 {
        close_stack(cx, doc, Which::Hint, focus_previous, fire);
        set_hint_parent(cx, doc, None);
    }
    if !contains(cx, doc, Which::Auto, Some(e)) {
        return;
    }
    hide_stack_until(cx, doc, e, Which::Auto, focus_previous, fire);
}

/// HTML «hide popover algorithm» (Blink `HidePopoverInternal`): `invoker` — `source` событий;
/// `focus_previous` — вернуть фокус; `fire` — с событиями и ожиданием `overlay`.
fn hide_internal<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    invoker: Option<Gc<'s, Node>>,
    focus_previous: bool,
    fire: bool,
) -> Fallible<()> {
    check!(ready(cx, el, Action::Hide, true, None));
    let Some(doc) = node::doc_of(cx, el) else { return Ok(()) };
    // Blink `ScopedPopoverHiding`.
    update(cx, doc, |s| s.hiding_nesting += 1);
    let was_hiding = state(cx, el).hiding;
    if !was_hiding {
        update(cx, el, |s| s.hiding = true);
    }
    let r = hide_steps(cx, el, doc, invoker, focus_previous, fire && !was_hiding);
    update(cx, doc, |s| s.hiding_nesting -= 1);
    if !was_hiding && let Some(d) = get(cx, el) {
        d.st.with(cx, |s| s.hiding = false);
    }
    r
}

fn hide_steps<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    doc: Gc<'s, Node>,
    invoker: Option<Gc<'s, Node>>,
    focus_previous: bool,
    fire: bool,
) -> Fallible<()> {
    let mut containing = None;
    if matches!(kind(cx, el), Some(Kind::Auto | Kind::Hint)) {
        if same(hint_parent(cx, doc), Some(el)) {
            close_stack(cx, doc, Which::Hint, focus_previous, fire);
            set_hint_parent(cx, doc, None);
        }
        hide_all_until(cx, Some(el), doc, focus_previous, fire);
        check!(ready(cx, el, Action::Hide, true, Some(doc)));
        containing = Some(if same(last(cx, doc, Which::Auto), Some(el)) { Which::Auto } else { Which::Hint });
    }
    if fire {
        top_layer::fire_beforetoggle(cx, el, false, invoker);
        check!(ready(cx, el, Action::Hide, true, Some(doc)));
        // Обработчик `beforetoggle` показал другой всплывающий элемент выше этого.
        for _ in 0..2 {
            if let Some(w) = containing
                && last(cx, doc, w).is_some_and(|t| !Gc::ptr_eq(t, el))
            {
                hide_all_until(cx, Some(el), doc, focus_previous, false);
                check!(ready(cx, el, Action::Hide, true, Some(doc)));
            }
        }
        top_layer::queue_toggle(cx, el, Reason::Popover, true, false, invoker);
        top_layer::schedule_for_removal(cx, el, Reason::Popover);
    } else {
        top_layer::remove_immediately(cx, el);
    }
    if kind(cx, el) != Some(Kind::Manual) {
        if contains(cx, doc, Which::Hint, Some(el)) {
            erase(cx, doc, Which::Hint, el);
            if len(cx, doc, Which::Hint) == 0 {
                set_hint_parent(cx, doc, None);
            }
        } else {
            erase(cx, doc, Which::Auto, el);
        }
    }
    set_invoker(cx, el, None);
    top_layer::set_popover_showing(cx, el, false);
    if let Some(prev) = top_layer::take_previously_focused(cx, el)
        && focus_previous
        && crate::shadow::adjusted_focus(cx, doc).is_some_and(|f| node::is_inclusive_ancestor(cx, el, f))
    {
        top_layer::focus_without_scroll(cx, prev);
    }
    top_layer::destroy(cx, el, Reason::Popover);
    Ok(())
}

// --- показ ---

fn watcher_cancel<'s>(_cx: &mut Scope<'s, '_>, _el: Gc<'s, Node>, _cancelable: bool) -> bool {
    true
}

/// Слушатель `close` наблюдателя (Blink `PopoverCloseWatcherEventListener`).
fn watcher_close<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let _ = hide_internal(cx, el, None, true, true);
}

/// HTML «show popover» (Blink `ShowPopoverInternal`).
fn show_internal<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, invoker: Option<Gc<'s, Node>>) -> Fallible<()> {
    check!(ready(cx, el, Action::Show, false, None));
    let Some(doc) = node::doc_of(cx, el) else { return Ok(()) };
    // Blink `ScopedPopoverShowing`.
    let was = update(cx, doc, |s| std::mem::replace(&mut s.showing, true));
    let r = show_steps(cx, el, doc, invoker);
    update(cx, doc, |s| s.showing = was);
    r
}

fn show_steps<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    doc: Gc<'s, Node>,
    invoker: Option<Gc<'s, Node>>,
) -> Fallible<()> {
    if !top_layer::fire_beforetoggle(cx, el, true, invoker) {
        return Ok(());
    }
    check!(ready(cx, el, Action::Show, true, Some(doc)));
    let mut restore_focus = false;
    let original = kind(cx, el);
    if matches!(original, Some(Kind::Auto | Kind::Hint)) {
        let valid = |cx: &mut Scope<'s, '_>, msg: &str| -> Result<bool, Exc> {
            if kind(cx, el) != original {
                return Err(("InvalidStateError", msg.to_string()));
            }
            ready(cx, el, Action::Show, true, Some(doc))
        };
        let parent = topmost_ancestor(cx, el, doc, invoker);
        let target = if contains(cx, doc, Which::Hint, parent) {
            // `auto` внутри `hint` становится `hint`.
            hide_all_until(cx, parent, doc, false, true);
            Which::Hint
        } else {
            close_stack(cx, doc, Which::Hint, false, true);
            set_hint_parent(cx, doc, None);
            check!(valid(cx, "The value of the popover attribute was changed while hiding hint popovers."));
            let parent = topmost_ancestor(cx, el, doc, invoker);
            if original == Some(Kind::Auto) {
                hide_all_until(cx, parent, doc, false, true);
                check!(valid(cx, "The popover attribute changed while hiding other popovers."));
                Which::Auto
            } else {
                if parent.is_some() && len(cx, doc, Which::Hint) == 0 {
                    set_hint_parent(cx, doc, parent);
                }
                Which::Hint
            }
        };
        check!(valid(cx, "The value of the popover attribute was changed while hiding popovers."));
        restore_focus = last(cx, doc, Which::Hint).is_none() && last(cx, doc, Which::Auto).is_none();
        push(cx, doc, target, el);
        top_layer::create_watcher(cx, el, Reason::Popover, Client { cancel: watcher_cancel, close: watcher_close });
    }
    top_layer::set_previously_focused(cx, el, None);
    let originally_focused = crate::focus::active_element(cx, doc);
    top_layer::add(cx, el);
    top_layer::set_popover_showing(cx, el, true);
    set_invoker(cx, el, invoker);
    focus_on_show(cx, el);
    let now_open = open(cx, el);
    if restore_focus && now_open {
        top_layer::set_previously_focused(cx, el, originally_focused);
    }
    if now_open {
        top_layer::queue_toggle(cx, el, Reason::Popover, false, true, invoker);
    } else {
        // Закрыт во время фокуса: простая задача без объединения с ожидающей.
        let (el, source) = (Root::new(el), invoker.map(Root::new));
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let el = el.get(cx);
            let source = source.as_ref().map(|s| s.get(cx));
            let e = crate::events::toggle_event(cx, "toggle", false, "closed", "open", source);
            crate::events::dispatch(cx, crate::events::Target::Node(el), e, None);
            Ok(())
        });
    }
    Ok(())
}

/// Blink `Element::IsAutofocusable`.
pub(crate) fn autofocusable<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.qual_name().is_some_and(|q| q.ns == ns!(html) || q.ns == ns!(svg)) && el.attribute(cx, "autofocus").is_some()
}

/// HTML «autofocus delegate» (Blink `ContainerNode::GetAutofocusDelegate`): первый потомок с
/// `autofocus`, фокусируемый сам или через область фокуса.
fn autofocus_delegate<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = node::next_in_tree(cx, root, root);
    while let Some(n) = cur {
        if n.is_element() && autofocusable(cx, n) {
            let area = if crate::focus::focusable(cx, n) { Some(n) } else { crate::focus::focusable_area(cx, n) };
            if area.is_some() {
                return area;
            }
        }
        cur = node::next_in_tree(cx, n, root);
    }
    None
}

/// Blink `Element::GetFocusDelegate` у `dialog` (не хозяина тени): делегат `autofocus`, иначе
/// первый потомок, фокусируемый с `FocusController::AdjustedTabIndex` ≥ 0 (атрибут `tabindex`,
/// по умолчанию 0), либо его область фокуса.
fn dialog_focus_delegate<'s>(cx: &mut Scope<'s, '_>, dialog: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if let Some(d) = autofocus_delegate(cx, dialog) {
        return Some(d);
    }
    let mut cur = node::next_in_tree(cx, dialog, dialog);
    while let Some(n) = cur {
        if n.is_element() {
            if crate::focus::focusable(cx, n) {
                let tab = n.attribute(cx, "tabindex").and_then(|v| crate::html_element::parse_int(&v)).unwrap_or(0);
                if tab >= 0 {
                    return Some(n);
                }
            }
            if let Some(area) = crate::focus::focusable_area(cx, n) {
                return Some(area);
            }
        }
        cur = node::next_in_tree(cx, n, dialog);
    }
    None
}

/// HTML «dialog focusing steps» (Blink `HTMLDialogElement::SetFocusForDialog`) для `dialog`,
/// показанного как всплывающий элемент: модальным он здесь быть не может (`IsPopoverReady`),
/// поэтому ветки снятия фокуса нет; очереди `autofocus` в Untra нет — `FinalizeAutofocus`
/// нечего очищать.
fn focus_dialog<'s>(cx: &mut Scope<'s, '_>, dialog: Gc<'s, Node>) {
    crate::html_dialog::remember_focus(cx, dialog);
    let control = if autofocusable(cx, dialog) {
        dialog
    } else {
        dialog_focus_delegate(cx, dialog).unwrap_or(dialog)
    };
    if crate::focus::focusable(cx, control) {
        crate::focus::focus_as(cx, control, FocusType::Script);
    }
}

/// HTML «popover focusing steps» (Blink `SetPopoverFocusOnShow`). Диалог — шаги фокуса диалога.
fn focus_on_show<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    // `UpdateStyleAndLayoutTreeForElement`: и без `autofocus`; новые поля документа получают внутреннюю тень.
    crate::style::computed_style(cx, el);
    if el.is_html_element("dialog") {
        focus_dialog(cx, el);
        return;
    }
    let control = if autofocusable(cx, el) { Some(el) } else { autofocus_delegate(cx, el) };
    if let Some(c) = control {
        crate::focus::focus_as(cx, c, FocusType::Script);
    }
}

// --- методы `HTMLElement` ---

/// `showPopover(options)`.
pub(crate) fn show_popover<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, source: Option<Gc<'s, Node>>) -> Fallible<()> {
    show_internal(cx, el, source)
}

/// `hidePopover()`.
pub(crate) fn hide_popover<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Fallible<()> {
    hide_internal(cx, el, None, true, true)
}

/// `togglePopover(options)` (Blink `HTMLElement::togglePopover`): `force` — `None`, если не задан.
pub(crate) fn toggle_popover<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    force: Option<bool>,
    source: Option<Gc<'s, Node>>,
) -> Fallible<bool> {
    let was_open = open(cx, el);
    let force = force.unwrap_or(!was_open);
    if !force && was_open {
        hide_popover(cx, el)?;
    } else if force && !was_open {
        show_internal(cx, el, source)?;
    } else if let Err(e) = ready(cx, el, Action::Toggle, false, None) {
        return Err(throw(e));
    }
    Ok(kind(cx, el).is_some() && top_layer::popover_showing(cx, el))
}

// --- точки вызова ---

/// Смена атрибута `popover` (Blink `HTMLElement::UpdatePopoverAttribute`): показанный элемент
/// при смене типа скрывается со старым типом.
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &html5ever::QualName, old: Option<&str>) {
    if &*name.local != "popover" || name.ns != ns!() || !el.is_html_element_any_ns() {
        return;
    }
    let current = match state(cx, el).held {
        Some(held) => held,
        None => kind_of(old),
    };
    let Some(current) = current else { return };
    let new = el.with_attribute(cx, "popover", kind_of);
    if new == Some(current) {
        return;
    }
    update(cx, el, |s| s.held = Some(Some(current)));
    if top_layer::popover_showing(cx, el) {
        let _ = hide_internal(cx, el, None, true, true);
    }
    update(cx, el, |s| s.held = None);
    if el.with_attribute(cx, "popover", kind_of).is_none() {
        // Blink `RemovePopoverData`: связи уходят с данными, ожидающий `toggle` остаётся, но
        // больше не объединяется.
        top_layer::detach_toggle(cx, el);
        top_layer::set_previously_focused(cx, el, None);
        set_invoker(cx, el, None);
    }
}

/// Показанный элемент снят из документа (Blink `HTMLElement::RemovedFrom`): скрытие без событий
/// и возврата фокуса; на время шагов элемент считается подключённым.
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if kind(cx, el).is_none() {
        return;
    }
    let Some(doc) = node::doc_of(cx, el) else { return };
    update(cx, doc, |s| s.removing += 1);
    let _ = hide_internal(cx, el, None, false, false);
    update(cx, doc, |s| s.removing -= 1);
}

/// Blink `HTMLElement::HandlePopoverLightDismissForClick`.
pub(crate) fn light_dismiss_for_click<'s>(cx: &mut Scope<'s, '_>, down: Gc<'s, Node>, up: Gc<'s, Node>) {
    let d = topmost_related(cx, down);
    let u = topmost_related(cx, up);
    if same(d, u)
        && let Some(doc) = node::doc_of(cx, down)
    {
        hide_all_until(cx, u, doc, false, true);
    }
}

/// Blink `Node::IsInTreeScope`: в документе или в теневом дереве.
pub(crate) fn in_tree_scope<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let root = node::root_of(cx, el);
    root.is_document() || root.is_shadow_root()
}

/// Blink `HTMLFormControlElement::IsValidPopoverTrigger`.
fn valid_trigger<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let submit = if el.is_html_element("button") {
        crate::html_dialog::button_type(cx, el) == "submit"
    } else if el.is_html_element("input") {
        match crate::forms::input_type(cx, el) {
            "button" | "reset" => false,
            "submit" | "image" => true,
            _ => return false,
        }
    } else {
        return false;
    };
    if !in_tree_scope(cx, el) || crate::html_element::is_disabled_form_control(cx, el) {
        return false;
    }
    !(submit && crate::forms::form_owner(cx, el).is_some())
}

/// Blink `HTMLFormControlElement::popoverTargetElement`: цель и действие.
fn target_of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<(Gc<'s, Node>, Action)> {
    if !valid_trigger(cx, el) {
        return None;
    }
    let t = crate::attr_elements::element(cx, el, "popovertarget")?;
    let t = crate::shadow::shadow_reference_target_or_self(cx, t)?;
    if !t.is_html_element_any_ns() || kind(cx, t).is_none() {
        return None;
    }
    let action = el.with_attribute(cx, "popovertargetaction", |v| match v {
        Some(v) if v.eq_ignore_ascii_case("show") => Action::Show,
        Some(v) if v.eq_ignore_ascii_case("hide") => Action::Hide,
        _ => Action::Toggle,
    });
    Some((t, action))
}

/// Поведение активации вызывателя (Blink `HTMLFormControlElement::HandlePopoverTriggering` →
/// `HTMLElement::HandleCommandInternal`): `target` — исходная цель `click`.
pub(crate) fn trigger<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, target: Gc<'s, Node>) {
    let Some((popover, action)) = target_of(cx, el) else { return };
    // Щелчок внутри всплывающего элемента, вложенного в вызыватель.
    let nested = !Gc::ptr_eq(el, popover)
        && crate::shadow::host_including_ancestor(cx, el, popover)
        && crate::shadow::host_including_ancestor(cx, popover, target);
    if !nested {
        run_command(cx, popover, action, el);
    }
}

/// Команда `action` вызывателя `invoker` над `popover` (Blink `HTMLElement::HandleCommandInternal`,
/// `*-popover`). Возврат — выполнена.
pub(crate) fn run_command<'s>(cx: &mut Scope<'s, '_>, popover: Gc<'s, Node>, action: Action, invoker: Gc<'s, Node>) -> bool {
    if kind(cx, popover).is_none() {
        return false;
    }
    let el = invoker;
    let Some(doc) = node::doc_of(cx, popover) else { return false };
    let can_show = matches!(action, Action::Toggle | Action::Show)
        && matches!(ready(cx, popover, Action::Show, true, Some(doc)), Ok(true));
    let can_hide = matches!(action, Action::Toggle | Action::Hide)
        && matches!(ready(cx, popover, Action::Hide, true, Some(doc)), Ok(true));
    if can_hide {
        let _ = hide_internal(cx, popover, Some(el), true, true);
    } else if can_show {
        // Blink `InvokePopover`.
        if open(cx, popover) {
            set_invoker(cx, popover, Some(el));
        } else {
            let _ = show_internal(cx, popover, Some(el));
        }
    } else if action == Action::Show && open(cx, popover) {
        set_invoker(cx, popover, Some(el));
    } else {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{Kind, kind_of, last_to_hide, related_position};

    /// Blink `GetPopoverTypeFromAttributeValue`: регистр не важен, пустое — `auto`, неверное —
    /// `manual`, нет атрибута — не всплывающий.
    #[test]
    fn kind_from_attribute() {
        assert_eq!(kind_of(None), None);
        assert_eq!(kind_of(Some("")), Some(Kind::Auto));
        assert_eq!(kind_of(Some("AuTo")), Some(Kind::Auto));
        assert_eq!(kind_of(Some("HINT")), Some(Kind::Hint));
        assert_eq!(kind_of(Some("manual")), Some(Kind::Manual));
        assert_eq!(kind_of(Some("invalid")), Some(Kind::Manual));
        assert_eq!(kind_of(Some(" auto")), Some(Kind::Manual));
    }

    /// Скрываются вершины выше конечной точки; на вершине — ничего.
    #[test]
    fn hide_until_endpoint() {
        assert_eq!(last_to_hide(3, Some(0)), Some(1));
        assert_eq!(last_to_hide(3, Some(2)), None);
        assert_eq!(last_to_hide(3, None), None);
    }

    /// `hint` выше любого `auto`, вне стеков — ниже всех.
    #[test]
    fn related_positions() {
        assert_eq!(related_position(None, None, 2), 0);
        assert_eq!(related_position(Some(1), None, 2), 2);
        assert_eq!(related_position(None, Some(0), 2), 3);
        assert!(related_position(None, Some(0), 5) > related_position(Some(4), None, 5));
    }
}
