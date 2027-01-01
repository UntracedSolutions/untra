//! Поведение `select` по умолчанию для ввода пользователя (ADR 015): Blink 157
//! `HTMLSelectElement::DefaultEventHandler` → `MenuListSelectType`/`ListBoxSelectType::
//! DefaultEventHandler` (`html/forms/select_type.cc`) и поиск по набору `TypeAhead`
//! (`type_ahead.cc`). Выпадающий список (`ShowPopup`) — состояние `select` без отрисовки:
//! `InternalPopupMenu` (список `ListPicker` во всплывающем окне, клавиатура окна уходит ему,
//! `WebFrameWidgetImpl::HandleKeyEvent`). События `input`/`change`/`click` создаёт движок —
//! доверенные.

use untra_bindings::HTMLOptionElementMethods;
use untra_js::{Gc, GcCell, Member, Scope, Trace};

use crate::Dom;
use crate::forms;
use crate::node::Node;
use crate::pointer::{MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT};

/// Blink `kTypeAheadTimeout`, мс.
const TYPE_AHEAD_TIMEOUT_MS: f64 = 1000.0;

/// Состояние `select` между событиями ввода (Blink `ListBoxSelectType` и `TypeAhead`).
#[derive(Trace)]
pub(crate) struct SelectState {
    /// `active_selection_anchor_`.
    anchor: Member<Node>,
    /// `active_selection_end_`.
    end: Member<Node>,
    #[no_trace]
    inner: GcCell<Inner>,
}

#[derive(Default)]
struct Inner {
    /// `cached_state_for_active_selection_`: выбор `option` (по номеру) при смене якоря.
    cached: Vec<bool>,
    /// `last_on_change_selection_`: выбор элементов списка при последнем `change`.
    last_on_change: Vec<bool>,
    /// `active_selection_state_`.
    active_state: bool,
    /// `is_in_non_contiguous_selection_`.
    non_contiguous: bool,
    /// `TypeAhead` самого `select`.
    typed: TypeAhead,
    /// `native_popup_is_visible_`: выпадающий список открыт.
    popup: bool,
    /// Выбранный элемент списка (номер в `GetListItems`) в выпадающем списке: значение списка
    /// `ListPicker`.
    highlight: Option<usize>,
    /// `index_to_select_on_cancel_` (`ProvisionalSelectionChanged`): выбор списка `ListPicker`,
    /// который закрытие без подтверждения применяет (`PopupDidCancel`).
    provisional: Option<usize>,
    /// `TypeAhead` списка в выпадающем списке (новый при каждом открытии).
    popup_typed: TypeAhead,
}

/// Blink `TypeAhead`.
#[derive(Default)]
struct TypeAhead {
    /// `buffer_` (UTF-16).
    buffer: Vec<u16>,
    /// `last_type_time_`, мс часов окна.
    last_type: Option<f64>,
    /// `repeating_char_`.
    repeating: u16,
}

impl TypeAhead {
    /// `TypeAhead::HasActiveSession`.
    fn active(&self, now: f64) -> bool {
        self.last_type.is_some_and(|t| now - t <= TYPE_AHEAD_TIMEOUT_MS)
    }

    /// Начало `TypeAhead::HandleEvent` (`kMatchPrefix | kCycleFirstChar`): префикс и сдвиг от
    /// выбранного; `None` — событие старее прошлого.
    fn step(&mut self, time: f64, c: u16) -> Option<(String, usize)> {
        if let Some(last) = self.last_type {
            if time < last {
                return None;
            }
            if time - last > TYPE_AHEAD_TIMEOUT_MS {
                self.buffer.clear();
            }
        }
        self.last_type = Some(time);
        self.buffer.push(c);
        let (prefix, offset) = if c == self.repeating {
            (vec![c], 1)
        } else if self.buffer.len() > 1 {
            self.repeating = 0;
            (self.buffer.clone(), 0)
        } else {
            self.repeating = c;
            (self.buffer.clone(), 1)
        };
        Some((String::from_utf16_lossy(&prefix), offset))
    }
}

/// Событие клавиши для [`key_default`]: `keydown` (`down`) или `keypress`.
pub(crate) struct Key<'a> {
    pub down: bool,
    /// `KeyboardEvent.key`.
    pub key: &'a str,
    /// `keyCode` (у `keypress` — он же `charCode`).
    pub key_code: u32,
    pub char_code: u32,
    pub mods: u16,
    /// `timeStamp` события, мс.
    pub time: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    DeselectOthers,
    NotChangeOthers,
    Range,
}

fn existing<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> Option<Gc<'s, SelectState>> {
    select.rare(cx).and_then(|r| r.select_type.get(cx))
}

fn state<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> Gc<'s, SelectState> {
    if let Some(s) = existing(cx, select) {
        return s;
    }
    let s = Gc::new(cx, SelectState { anchor: Member::empty(), end: Member::empty(), inner: GcCell::new(Inner::default()) });
    select.ensure_rare(cx).select_type.set(cx, Some(s));
    s
}

/// Blink `GetListItems`: `option`, `hr` и `optgroup` — дети `select` и дети его `optgroup`;
/// `f` получает номер элемента и сам элемент, ложь — стоп.
fn each_item<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, mut f: impl FnMut(&mut Scope<'s, '_>, usize, Gc<'s, Node>) -> bool) {
    let item = |n: Gc<'s, Node>| n.is_html_element("option") || n.is_html_element("hr");
    let mut i = 0;
    let mut c = select.first_child(cx);
    while let Some(ch) = c {
        if item(ch) || ch.is_html_element("optgroup") {
            if !f(cx, i, ch) {
                return;
            }
            i += 1;
        }
        if ch.is_html_element("optgroup") {
            let mut g = ch.first_child(cx);
            while let Some(o) = g {
                if item(o) {
                    if !f(cx, i, o) {
                        return;
                    }
                    i += 1;
                }
                g = o.next_sibling(cx);
            }
        }
        c = ch.next_sibling(cx);
    }
}

fn item_at<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, at: usize) -> Option<Gc<'s, Node>> {
    let mut r = None;
    each_item(cx, select, |_, i, n| {
        if i == at {
            r = Some(n);
        }
        r.is_none()
    });
    r
}

fn item_index<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, n: Gc<'s, Node>) -> Option<usize> {
    let mut r = None;
    each_item(cx, select, |_, i, x| {
        if Gc::ptr_eq(x, n) {
            r = Some(i);
        }
        r.is_none()
    });
    r
}

/// `Selected()` каждого `option` по номеру в `options` (у одиночного выбора — по правилам
/// `selectedIndex`, с выбором по умолчанию).
fn selection<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> Vec<bool> {
    let multiple = forms::is_multiple(cx, select);
    let at = forms::selected_index(cx, select);
    let mut out = Vec::new();
    forms::each_option(cx, select, |cx, k, o| {
        out.push(if multiple { forms::own_selectedness(cx, o) } else { i32::try_from(k).is_ok_and(|k| k == at) });
        true
    });
    out
}

/// Blink `SelectedOption`: первый выбранный `option`.
fn selected_option<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let i = usize::try_from(forms::selected_index(cx, select)).ok()?;
    forms::option_at(cx, select, i)
}

/// Blink `LastSelectedOption`.
fn last_selected_option<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let k = selection(cx, select).iter().rposition(|s| *s)?;
    forms::option_at(cx, select, k)
}

fn display_none<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    crate::style::computed_style(cx, el).and_then(|s| s.value("display")).is_none_or(|d| d == "none")
}

/// Blink `SelectType::NextValidOption`: от элемента списка `from` (не включая) в сторону `dir`
/// — последний годный `option` не дальше `skip` элементов (элементы не-`option` в счёте).
fn next_valid<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, from: isize, dir: isize, skip: isize) -> Option<Gc<'s, Node>> {
    let menu = forms::uses_menu_list(cx, select);
    let mut valid = Vec::new();
    each_item(cx, select, |cx, _, el| {
        let ok = el.is_html_element("option")
            && !display_none(cx, el)
            && !forms::option_disabled(cx, el)
            && (menu || crate::mouse_select::has_layout(cx, el));
        valid.push(ok);
        true
    });
    let mut last = None;
    let mut skip = skip;
    let mut i = from + dir;
    while let Some(&ok) = usize::try_from(i).ok().and_then(|k| valid.get(k)) {
        let at = i;
        i += dir;
        skip -= 1;
        if !ok {
            continue;
        }
        last = usize::try_from(at).ok();
        if skip <= 0 {
            break;
        }
    }
    item_at(cx, select, last?)
}

fn list_index<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, o: Option<Gc<'s, Node>>) -> Option<isize> {
    item_index(cx, select, o?).and_then(|i| isize::try_from(i).ok())
}

fn item_count<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> isize {
    let mut n = 0;
    each_item(cx, select, |_, _, _| {
        n += 1;
        true
    });
    n
}

/// Blink `NextSelectableOption`.
fn next_selectable<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, start: Option<Gc<'s, Node>>) -> Option<Gc<'s, Node>> {
    let from = list_index(cx, select, start).unwrap_or(-1);
    next_valid(cx, select, from, 1, 1)
}

/// Blink `PreviousSelectableOption`.
fn previous_selectable<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, start: Option<Gc<'s, Node>>) -> Option<Gc<'s, Node>> {
    let from = match list_index(cx, select, start) {
        Some(i) => i,
        None => item_count(cx, select),
    };
    next_valid(cx, select, from, -1, 1)
}

/// Blink `ListBoxSelectType::NextSelectableOptionPageAway` (`ListBoxSize() - 1`).
fn page_away<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, start: Option<Gc<'s, Node>>, forward: bool) -> Option<Gc<'s, Node>> {
    let size = isize::try_from(forms::display_size(cx, select)).unwrap_or(isize::MAX);
    page_away_by(cx, select, start, forward, size - 1)
}

fn page_away_by<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, start: Option<Gc<'s, Node>>, forward: bool, page: isize) -> Option<Gc<'s, Node>> {
    let start = list_index(cx, select, start).unwrap_or(-1);
    let edge = if forward { 0 } else { item_count(cx, select) - 1 };
    let skip = page + if forward { start } else { edge - start };
    next_valid(cx, select, edge, if forward { 1 } else { -1 }, skip)
}

/// Blink `HTMLSelectElement::SelectOption(option, kDeselectOtherOptionsFlag |
/// kMakeOptionDirtyFlag | kDispatchInputAndChangeEventFlag)`: у выпадающего списка `input` и
/// `change` — если выбранный `option` сменился (`last_on_change_option_`).
fn select_option<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, option: Gc<'s, Node>) {
    let before = selected_option(cx, select);
    forms::each_option(cx, select, |cx, _, o| {
        forms::set_selectedness(cx, o, Gc::ptr_eq(o, option));
        true
    });
    forms::update(cx, select, |s| s.dirty_value = false);
    did_select_option(cx, select, Some(option), true);
    if forms::uses_menu_list(cx, select) && !before.is_some_and(|b| Gc::ptr_eq(b, option)) {
        forms::fire_bubbling(cx, select, "input", true);
        forms::fire_bubbling(cx, select, "change", false);
    }
}

/// Blink `ListBoxSelectType::DidSelectOption` (выбор из скрипта и ввода): якорь и конец
/// активного выбора — выбранный `option` (у одиночного выбора и со сбросом прочих — всегда).
pub(crate) fn did_select_option<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, option: Option<Gc<'s, Node>>, deselect: bool) {
    let Some(option) = option else { return };
    if forms::uses_menu_list(cx, select) {
        return;
    }
    let st = state(cx, select);
    let single = !forms::is_multiple(cx, select);
    if st.anchor.get(cx).is_none() || single || deselect {
        set_anchor(cx, select, Some(option));
    }
    if st.end.get(cx).is_none() || single || deselect {
        st.end.set(cx, Some(option));
    }
}

/// Blink `SetActiveSelectionAnchor` → `SaveListboxActiveSelection`.
fn set_anchor<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, option: Option<Gc<'s, Node>>) {
    let st = state(cx, select);
    st.anchor.set(cx, option);
    let sel = selection(cx, select);
    st.inner.with(cx, |i| i.cached = sel);
}

/// Blink `ListBoxSelectType::SaveLastSelection`.
fn save_last_selection<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) {
    let sel = items_selection(cx, select);
    state(cx, select).inner.with(cx, |i| i.last_on_change = sel);
}

/// Выбор по элементам списка (не-`option` — ложь); `option` идут в том же порядке, что в
/// `options`.
fn items_selection<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> Vec<bool> {
    let sel = selection(cx, select);
    let mut k = 0;
    let mut out = Vec::new();
    each_item(cx, select, |_, _, it| {
        let on = it.is_html_element("option") && {
            k += 1;
            sel.get(k - 1).copied().unwrap_or(false)
        };
        out.push(on);
        true
    });
    out
}

/// Blink `ListBoxSelectType::ListBoxOnChange`.
fn list_box_on_change<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) {
    let now = items_selection(cx, select);
    let st = state(cx, select);
    let fire = st.inner.with(cx, |i| {
        if i.last_on_change.is_empty() || i.last_on_change.len() != now.len() {
            return Some(false);
        }
        let changed = i.last_on_change != now;
        i.last_on_change = now;
        changed.then_some(true)
    });
    match fire {
        Some(true) => {
            forms::fire_bubbling(cx, select, "input", true);
            forms::fire_bubbling(cx, select, "change", false);
        }
        Some(false) => forms::fire_bubbling(cx, select, "change", false),
        None => {}
    }
}

/// Blink `DeselectItemsWithoutValidation(except)`.
fn deselect_items<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, except: Option<Gc<'s, Node>>) {
    forms::each_option(cx, select, |cx, _, o| {
        if !except.is_some_and(|e| Gc::ptr_eq(e, o)) {
            forms::set_selectedness(cx, o, false);
        }
        true
    });
}

/// Blink `ListBoxSelectType::UpdateListBoxSelection`.
fn update_list_box_selection<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, deselect_others: bool) {
    let st = state(cx, select);
    let idx = |cx: &mut Scope<'s, '_>, m: &Member<Node>| {
        m.get(cx).and_then(|n| forms::option_index(cx, select, n)).and_then(|i| isize::try_from(i).ok()).unwrap_or(-1)
    };
    let (a, e) = (idx(cx, &st.anchor), idx(cx, &st.end));
    let (start, end) = (a.min(e), a.max(e));
    let (active, cached) = st.inner.with(cx, |i| (i.active_state, i.cached.clone()));
    forms::each_option(cx, select, |cx, k, o| {
        if forms::option_disabled(cx, o) || !crate::mouse_select::has_layout(cx, o) {
            return true;
        }
        let ki = isize::try_from(k).unwrap_or(isize::MAX);
        let v = if ki >= start && ki <= end { active } else if deselect_others { false } else { cached.get(k).copied().unwrap_or(false) };
        forms::set_selectedness(cx, o, v);
        true
    });
}

/// Blink `ListBoxSelectType::UpdateSelectedState`.
fn update_selected_state<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, clicked: Gc<'s, Node>, mode: Mode) {
    save_last_selection(cx, select);
    let st = state(cx, select);
    st.inner.with(cx, |i| i.active_state = true);
    let mode = if forms::is_multiple(cx, select) { mode } else { Mode::DeselectOthers };
    let sel = selection(cx, select);
    let selected = forms::option_index(cx, select, clicked).is_some_and(|k| sel.get(k).copied().unwrap_or(false));
    if selected && mode == Mode::NotChangeOthers {
        st.inner.with(cx, |i| i.active_state = false);
        forms::set_selectedness(cx, clicked, false);
    }
    if mode == Mode::DeselectOthers {
        deselect_items(cx, select, Some(clicked));
    }
    if st.anchor.get(cx).is_none() && mode != Mode::NotChangeOthers {
        let first = selected_option(cx, select);
        set_anchor(cx, select, first);
    }
    if !forms::option_disabled(cx, clicked) {
        forms::set_selectedness(cx, clicked, true);
    }
    if st.anchor.get(cx).is_none() || mode != Mode::Range {
        set_anchor(cx, select, Some(clicked));
    }
    st.end.set(cx, Some(clicked));
    update_list_box_selection(cx, select, mode != Mode::NotChangeOthers);
}

/// Blink `ListBoxSelectType::ToggleSelection`.
fn toggle_selection<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, option: Gc<'s, Node>) {
    state(cx, select).inner.with(cx, |i| i.active_state = !i.active_state);
    update_selected_state(cx, select, option, Mode::NotChangeOthers);
    list_box_on_change(cx, select);
}

/// Предусловия Blink `HTMLSelectElement::DefaultEventHandler`: есть бокс, не выключен.
fn handles_events<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> bool {
    crate::mouse_select::has_layout(cx, select) && !crate::html_element::is_disabled_form_control(cx, select)
}

/// Действие по умолчанию `select` для `keydown`/`keypress` (Blink `HTMLSelectElement::
/// DefaultEventHandler`); возврат — обработано.
pub(crate) fn key_default<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, k: &Key) -> bool {
    if !handles_events(cx, select) {
        return false;
    }
    let handled = if forms::uses_menu_list(cx, select) { menu_list_key(cx, select, k) } else { list_box_key(cx, select, k) };
    if handled {
        return true;
    }
    // `TypeAhead::ShouldHandleKeyboardEvent`.
    if !k.down && k.mods & (MOD_CTRL | MOD_ALT | MOD_META) == 0 && printable(k.char_code) {
        type_ahead_find(cx, select, k);
        return true;
    }
    false
}

/// Blink `MenuListSelectType::HandlePopupOpenKeyboardEvent`.
fn popup_open_key<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> bool {
    crate::focus::focus_as(cx, select, crate::user_state::FocusType::Script);
    if !handles_events(cx, select) {
        return false;
    }
    show_popup(cx, select);
    true
}

/// Blink `MenuListSelectType::DefaultEventHandler` (клавиатура).
fn menu_list_key<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, k: &Key) -> bool {
    if k.down {
        // `ShouldOpenPopupForKeyDownEvent`.
        let vertical = matches!(k.key, "ArrowDown" | "ArrowUp");
        let alt = k.mods & MOD_ALT != 0;
        let ctrl = k.mods & MOD_CTRL != 0;
        if (vertical && alt) || (!alt && !ctrl && k.key == "F4") {
            return popup_open_key(cx, select);
        }
        if k.mods & (MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_META) != 0 {
            return false;
        }
        let selected = selected_option(cx, select);
        let at = list_index(cx, select, selected).unwrap_or(-1);
        let option = match k.key {
            "ArrowDown" | "ArrowRight" => next_valid(cx, select, at, 1, 1),
            "ArrowUp" | "ArrowLeft" => next_valid(cx, select, at, -1, 1),
            "PageDown" => next_valid(cx, select, at, 1, 3),
            "PageUp" => next_valid(cx, select, at, -1, 3),
            "Home" => next_selectable(cx, select, None),
            "End" => previous_selectable(cx, select, None),
            _ => return false,
        };
        if let Some(o) = option {
            select_option(cx, select, o);
        }
        return true;
    }
    // `ShouldOpenPopupForKeyPressEvent`.
    if (k.key_code == 0x20 && !type_ahead_active(cx, select, k.time)) || k.key_code == 0x0D {
        return popup_open_key(cx, select);
    }
    false
}

/// Blink `ListBoxSelectType::DefaultEventHandler` (клавиатура; письмо горизонтальное).
fn list_box_key<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, k: &Key) -> bool {
    let multiple = forms::is_multiple(cx, select);
    let control = k.mods & MOD_CTRL != 0;
    let shift = k.mods & MOD_SHIFT != 0;
    if !k.down {
        if k.key_code == 0x0D {
            crate::keyboard::implicit_submission(cx, select, k.mods);
            return true;
        }
        let non_contiguous = existing(cx, select).is_some_and(|s| s.inner.with(cx, |i| i.non_contiguous));
        if multiple && k.key_code == 0x20 && non_contiguous {
            let end = existing(cx, select).and_then(|s| s.end.get(cx));
            let option = match end {
                Some(e) => Some(e),
                None => {
                    let last = last_selected_option(cx, select);
                    next_selectable(cx, select, last)
                }
            };
            if let Some(o) = option {
                toggle_selection(cx, select, o);
                return true;
            }
        }
        return false;
    }
    let active_end = existing(cx, select).and_then(|s| s.end.get(cx));
    let mut handled = false;
    let mut end_option = None;
    match active_end {
        None => match k.key {
            "ArrowDown" | "PageDown" => {
                let start = last_selected_option(cx, select);
                handled = true;
                end_option = if k.key == "ArrowDown" { next_selectable(cx, select, start) } else { page_away(cx, select, start, true) };
            }
            "ArrowUp" | "PageUp" => {
                let start = selected_option(cx, select);
                handled = true;
                end_option = if k.key == "ArrowUp" { previous_selectable(cx, select, start) } else { page_away(cx, select, start, false) };
            }
            _ => {}
        },
        Some(e) => {
            let next = match k.key {
                "ArrowDown" => Some(next_selectable(cx, select, Some(e))),
                "ArrowUp" => Some(previous_selectable(cx, select, Some(e))),
                "PageDown" => Some(page_away(cx, select, Some(e), true)),
                "PageUp" => Some(page_away(cx, select, Some(e), false)),
                _ => None,
            };
            if let Some(n) = next {
                end_option = n;
                handled = true;
            }
        }
    }
    if k.key == "Home" {
        end_option = next_selectable(cx, select, None);
        handled = true;
    } else if k.key == "End" {
        end_option = previous_selectable(cx, select, None);
        handled = true;
    }
    if multiple && k.key_code == 0x20 && control && let Some(e) = active_end {
        toggle_selection(cx, select, e);
        return true;
    }
    let Some(end_option) = end_option.filter(|_| handled) else { return false };
    save_last_selection(cx, select);
    let st = state(cx, select);
    st.end.set(cx, Some(end_option));
    let non_contiguous = multiple && control;
    let select_new = !multiple || shift || !non_contiguous;
    st.inner.with(cx, |i| {
        i.non_contiguous = non_contiguous;
        if select_new {
            i.active_state = true;
        }
    });
    let deselect_others = !multiple || (!shift && select_new);
    if st.anchor.get(cx).is_none() || deselect_others {
        if deselect_others {
            deselect_items(cx, select, None);
        }
        set_anchor(cx, select, Some(end_option));
    }
    if select_new {
        update_list_box_selection(cx, select, deselect_others);
        list_box_on_change(cx, select);
    }
    true
}

/// ICU `u_isprint` (Blink `unicode::IsPrintableChar`): не категории C.
fn printable(c: u32) -> bool {
    use icu_properties::CodePointMapData;
    use icu_properties::props::GeneralCategory as G;
    let Some(ch) = char::from_u32(c) else { return false };
    !matches!(
        CodePointMapData::<G>::new().get(ch),
        G::Control | G::Format | G::Surrogate | G::PrivateUse | G::Unassigned
    )
}

/// Blink `TypeAhead::HasActiveSession`.
fn type_ahead_active<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, now: f64) -> bool {
    existing(cx, select).is_some_and(|s| s.inner.with(cx, |i| i.typed.active(now)))
}

/// Blink `StripLeadingWhiteSpace` (`TypeAhead`).
fn strip_leading(s: &str) -> &str {
    s.trim_start_matches(|c: char| c == '\u{a0}' || c.is_whitespace())
}

/// Blink `StartsWithIgnoringCaseAndAccents` без снятия диакритики (долг SPEC): посимвольно
/// после перевода в нижний регистр.
fn starts_with_ignoring_case(text: &str, prefix: &str) -> bool {
    let mut t = text.chars().flat_map(char::to_lowercase);
    prefix.chars().flat_map(char::to_lowercase).all(|p| t.next() == Some(p))
}

/// Blink `HTMLSelectElement::TypeAheadFind` (`kMatchPrefix | kCycleFirstChar`).
fn type_ahead_find<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, k: &Key) {
    let Ok(c) = u16::try_from(k.char_code) else { return };
    let st = state(cx, select);
    let Some((prefix, offset)) = st.inner.with(cx, |i| i.typed.step(k.time, c)) else { return };
    let selected = selected_option(cx, select).and_then(|o| item_index(cx, select, o)).unwrap_or(0);
    let Some(option) = type_ahead_match(cx, select, &prefix, selected + offset) else { return };
    select_option(cx, select, option);
    if !forms::uses_menu_list(cx, select) {
        list_box_on_change(cx, select);
    }
}

/// Поиск `TypeAhead::HandleEvent`: от элемента списка `from` по кругу — первый включённый
/// `option`, подпись которого (`OptionAtIndex`) начинается с `prefix`.
fn type_ahead_match<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, prefix: &str, from: usize) -> Option<Gc<'s, Node>> {
    let n = usize::try_from(item_count(cx, select)).unwrap_or(0);
    if n == 0 || prefix.is_empty() {
        return None;
    }
    let mut index = from % n;
    for _ in 0..n {
        let it = item_at(cx, select, index)?;
        if it.is_html_element("option") && !forms::option_disabled(cx, it) {
            let label = <Node as HTMLOptionElementMethods<Dom>>::label(it, cx);
            if starts_with_ignoring_case(strip_leading(&label), prefix) {
                return Some(it);
            }
        }
        index = (index + 1) % n;
    }
    None
}

/// `select` в пути события от `target` (цель или предок).
fn select_of<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = Some(target);
    while let Some(n) = cur {
        if n.is_html_element("select") {
            return Some(n);
        }
        cur = n.parent(cx);
    }
    None
}

/// Неотменённый `mousedown` (Blink `MenuListSelectType`/`ListBoxSelectType::
/// DefaultEventHandler`); возврат — обработано (фокус и выделение мышью не идут).
pub(crate) fn mouse_down<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, left: bool, mods: u16) -> bool {
    let Some(select) = select_of(cx, target) else { return false };
    if !left || !handles_events(cx, select) {
        return false;
    }
    if forms::uses_menu_list(cx, select) {
        crate::focus::focus(cx, select);
        if handles_events(cx, select) {
            if popup_is_open(cx, select) {
                hide_popup(cx, select);
            } else {
                show_popup(cx, select);
            }
        }
        return true;
    }
    crate::focus::focus_as(cx, select, crate::user_state::FocusType::Script);
    if !handles_events(cx, select) || !target.is_html_element("option") {
        return false;
    }
    if !forms::option_disabled(cx, target) {
        let control = mods & MOD_CTRL != 0;
        let mode = if mods & MOD_SHIFT != 0 {
            Mode::Range
        } else if control {
            Mode::NotChangeOthers
        } else {
            Mode::DeselectOthers
        };
        update_selected_state(cx, select, target, mode);
    }
    true
}

/// Неотменённый `mousemove` с нажатой левой кнопкой: выбор протяжкой в списке.
pub(crate) fn mouse_move<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) {
    let Some(select) = select_of(cx, target) else { return };
    if !handles_events(cx, select) || forms::uses_menu_list(cx, select) {
        return;
    }
    let Some(st) = existing(cx, select) else { return };
    // Нажатие было не в этом списке.
    if st.inner.with(cx, |i| i.last_on_change.is_empty()) || !target.is_html_element("option") {
        return;
    }
    if forms::is_multiple(cx, select) {
        if st.anchor.get(cx).is_none() {
            return;
        }
        st.end.set(cx, Some(target));
        update_list_box_selection(cx, select, false);
    } else {
        set_anchor(cx, select, Some(target));
        st.end.set(cx, Some(target));
        update_list_box_selection(cx, select, true);
    }
}

/// Неотменённый `mouseup` левой кнопкой: `HandleMouseRelease` списка.
pub(crate) fn mouse_up<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) {
    let Some(select) = select_of(cx, target) else { return };
    if !handles_events(cx, select) || forms::uses_menu_list(cx, select) {
        return;
    }
    if existing(cx, select).is_some_and(|s| !s.inner.with(cx, |i| i.last_on_change.is_empty())) {
        list_box_on_change(cx, select);
    }
}

/// Blink `HTMLSelectElement::DispatchBlurEvent` → `DidBlur`: у списка — сброс
/// `last_on_change_selection_`; у выпадающего — закрытие открытого списка (`HidePopup`; `input`/
/// `change` при смене выбора вне `SelectOption` не нужны: любая смена выбора идёт через выбор).
pub(crate) fn did_blur<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if el.is_html_element("select")
        && let Some(st) = existing(cx, el)
    {
        st.inner.with(cx, |i| i.last_on_change.clear());
        hide_popup(cx, el);
    }
}

pub(crate) fn popup_is_open<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> bool {
    existing(cx, select).is_some_and(|s| s.inner.with(cx, |i| i.popup))
}

/// Открытый выпадающий список документа `doc`: он у `select` в фокусе (открытие ставит фокус,
/// `blur` закрывает). Без бокса — закрыт (Blink `DidDetachLayoutTree`, без событий).
pub(crate) fn open_popup<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let select = crate::focus::active_element(cx, doc).filter(|f| f.is_html_element("select"))?;
    if !popup_is_open(cx, select) {
        return None;
    }
    if !crate::mouse_select::has_layout(cx, select) {
        close_popup(cx, select);
        return None;
    }
    Some(select)
}

/// Выбранный вариант в открытом выпадающем списке (для пользователя — подсвеченный пункт):
/// номер в `select.options`, -1 — нет; `None` — список закрыт.
pub fn popup_selection<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> Option<i32> {
    let doc = <Node as untra_bindings::NodeMethods<Dom>>::owner_document(select, cx)?;
    let open = open_popup(cx, doc)?;
    if !Gc::ptr_eq(open, select) {
        return None;
    }
    let at = state(cx, select).inner.with(cx, |i| i.highlight);
    let option = at.and_then(|k| item_at(cx, select, k));
    Some(option.and_then(|o| forms::option_index(cx, select, o)).and_then(|k| i32::try_from(k).ok()).unwrap_or(-1))
}

/// Blink `MenuListSelectType::ShowPopup` (`SetNativePopupIsVisible(true)`): у списка — выбор
/// `select` (`selectedIndex` конфигурации `ListPicker`, выбранный пункт меню). Видимость
/// `select` в окне не проверяется (долг SPEC).
fn show_popup<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) {
    if popup_is_open(cx, select) || !crate::mouse_select::has_layout(cx, select) {
        return;
    }
    let at = selected_option(cx, select).and_then(|o| item_index(cx, select, o));
    state(cx, select).inner.with(cx, |i| {
        i.popup = true;
        i.highlight = at;
        i.provisional = None;
        i.popup_typed = TypeAhead::default();
    });
    // `:open` (Blink `SetNativePopupIsVisible` → `PseudoStateChanged(kPseudoOpen)`).
    let edit = crate::node::bump_dirty(cx, crate::node::TreeBump::Other, select, crate::node::StyleDirt::State(&[untra_style::DomState::Open]));
    crate::rendering::pseudo_class_changed(cx, select, &[untra_style::DomState::Open], edit);
}

/// Blink `PopupDidHide` (`SetNativePopupIsVisible(false)`); возврат — `index_to_select_on_cancel_`.
fn close_popup<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> Option<usize> {
    let st = existing(cx, select)?;
    let (was, provisional) = st.inner.with(cx, |i| {
        let was = std::mem::replace(&mut i.popup, false);
        i.highlight = None;
        (was, i.provisional.take())
    });
    if was {
        let edit = crate::node::bump_dirty(cx, crate::node::TreeBump::Other, select, crate::node::StyleDirt::State(&[untra_style::DomState::Open]));
        crate::rendering::pseudo_class_changed(cx, select, &[untra_style::DomState::Open], edit);
    }
    provisional
}

/// Blink `HidePopup(kNormal)`: `InternalPopupMenu::CancelPopup` (закрытие, затем
/// `PopupDidCancel`: применение выбора списка, если он менялся).
pub(crate) fn hide_popup<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) {
    if !popup_is_open(cx, select) {
        return;
    }
    if let Some(at) = close_popup(cx, select) {
        select_option_by_popup(cx, select, at);
    }
}

/// Blink `HTMLSelectElement::SelectOptionByPopup`: вариант уже выбран — ничего, иначе
/// `SelectOption` с `input`/`change`.
fn select_option_by_popup<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, at: usize) {
    if let Some(st) = existing(cx, select) {
        st.inner.with(cx, |i| i.provisional = None);
    }
    let Some(option) = item_at(cx, select, at).filter(|o| o.is_html_element("option")) else { return };
    if selected_option(cx, select).is_some_and(|s| Gc::ptr_eq(s, option)) {
        return;
    }
    select_option(cx, select, option);
}

/// Подтверждение выбора в выпадающем списке: `InternalPopupMenu::SetValueAndClosePopup` с
/// клавиатуры (выбор, закрытие, `click` без `mouseup`).
fn accept_popup<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) {
    let at = state(cx, select).inner.with(cx, |i| i.highlight);
    if let Some(at) = at {
        select_option_by_popup(cx, select, at);
    }
    close_popup(cx, select);
    crate::pointer::popup_click(cx, select);
}

/// Клавиша окна при открытом выпадающем списке `select` (страница её не видит):
/// список `ListPicker` (`list_picker.js` `handleKeyDown_`, затем `ListBoxSelectType` списка
/// размера 20 и его `TypeAhead`): `keydown` Escape — отмена, Tab/Enter — подтверждение,
/// Alt+стрелка вверх/вниз — отмена задачей; стрелки, PageUp/PageDown, Home/End — выбор
/// списка; `keypress` — поиск по набору. Возврат — `keydown` обработан.
pub(crate) fn popup_key<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, k: &Key) -> bool {
    if !k.down {
        // `ListBoxSelectType`: Enter — неявная отправка формы списка (формы нет).
        if k.key_code == 0x0D {
            return true;
        }
        if k.mods & (MOD_CTRL | MOD_ALT | MOD_META) == 0 && printable(k.char_code) {
            popup_type_ahead(cx, select, k);
            return true;
        }
        return false;
    }
    match k.key {
        "Escape" => hide_popup(cx, select),
        "Tab" | "Enter" => accept_popup(cx, select),
        "ArrowDown" | "ArrowUp" if k.mods & MOD_ALT != 0 => {
            // `setTimeout(closePopup, 0)`.
            let s = untra_js::Root::new(select);
            untra_js::event_loop::post_task(cx, untra_js::event_loop::TaskSource::Timer, move |cx| {
                let s = s.get(cx);
                hide_popup(cx, s);
                Ok(())
            });
        }
        _ => {
            let end = state(cx, select).inner.with(cx, |i| i.highlight);
            let end = end.and_then(|k| item_at(cx, select, k));
            const PAGE: isize = 20 - 1;
            let next = match k.key {
                "ArrowDown" if end.is_some() => next_selectable(cx, select, end),
                "ArrowUp" if end.is_some() => previous_selectable(cx, select, end),
                "ArrowDown" | "ArrowUp" => {
                    if k.key == "ArrowDown" { next_selectable(cx, select, None) } else { previous_selectable(cx, select, None) }
                }
                "PageDown" => page_away_by(cx, select, end, true, PAGE),
                "PageUp" => page_away_by(cx, select, end, false, PAGE),
                "Home" => next_selectable(cx, select, None),
                "End" => previous_selectable(cx, select, None),
                _ => return false,
            };
            let Some(next) = next else { return false };
            popup_choose(cx, select, next);
        }
    }
    true
}

/// Выбор `option` в выпадающем списке: при смене — `change` списка `ListPicker` →
/// `ProvisionalSelectionChanged`.
fn popup_choose<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, option: Gc<'s, Node>) {
    let Some(at) = item_index(cx, select, option) else { return };
    state(cx, select).inner.with(cx, |i| {
        if i.highlight != Some(at) {
            i.highlight = Some(at);
            i.provisional = Some(at);
        }
    });
}

/// `TypeAheadFind` списка выпадающего списка: от его выбора.
fn popup_type_ahead<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, k: &Key) -> bool {
    let Ok(c) = u16::try_from(k.char_code) else { return false };
    let st = state(cx, select);
    let Some((prefix, offset)) = st.inner.with(cx, |i| i.popup_typed.step(k.time, c)) else { return false };
    let from = st.inner.with(cx, |i| i.highlight).unwrap_or(0);
    let Some(option) = type_ahead_match(cx, select, &prefix, from + offset) else { return false };
    popup_choose(cx, select, option);
    true
}
