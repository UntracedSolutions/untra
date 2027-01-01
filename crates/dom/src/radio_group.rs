//! Группа радиокнопок для клавиатуры: стрелки (Blink `RadioInputType::HandleKeydownEvent`) и
//! последняя кнопка в фокусе (`RadioButtonGroup::last_focused_button_`) — вход порядка Tab
//! (`RadioInputType::IsKeyboardFocusableSlow`).

use crate::forms::{checked, form_owner, input_type};
use crate::node::{Node, doc_of, next_in_tree, root_of};
use crate::pointer::{MOD_ALT, MOD_CTRL, MOD_META};
use crate::user_state::FocusType;
use untra_js::{Gc, MemberVec, Scope, Trace, WeakMember};

/// Последняя кнопка в фокусе одной группы: слабая ячейка списка документа.
#[derive(Trace)]
pub struct LastFocused {
    el: WeakMember<Node>,
}

fn is_radio<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.is_html_element("input") && input_type(cx, el) == "radio"
}

/// Радиокнопки `a` и `b` одного дерева — с одним именем (пустое равно пустому) и одной формой.
fn same_name_and_form<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Node>, b: Gc<'s, Node>) -> bool {
    if a.attribute(cx, "name").unwrap_or_default() != b.attribute(cx, "name").unwrap_or_default() {
        return false;
    }
    match (form_owner(cx, a), form_owner(cx, b)) {
        (Some(x), Some(y)) => Gc::ptr_eq(x, y),
        (None, None) => true,
        _ => false,
    }
}

fn has_name<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.attribute(cx, "name").is_some_and(|n| !n.is_empty())
}

/// Отмеченная кнопка группы `el`, кроме неё самой (Blink `CheckedRadioButtonForGroup`).
pub(crate) fn checked_button<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if !has_name(cx, el) {
        return None;
    }
    let root = root_of(cx, el);
    let mut cur = next_in_tree(cx, root, root);
    while let Some(n) = cur {
        if !Gc::ptr_eq(n, el) && is_radio(cx, n) && checked(cx, n) && same_name_and_form(cx, el, n) {
            return Some(n);
        }
        cur = next_in_tree(cx, n, root);
    }
    None
}

/// Стрелка `key` на радиокнопке `el`: фокус и щелчок — соседней фокусируемой кнопке группы, за
/// краем — с другого конца. Возврат — обработано.
pub(crate) fn arrow<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, key: &str, mods: u16) -> bool {
    if !matches!(key, "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight")
        || mods & (MOD_CTRL | MOD_META | MOD_ALT) != 0
        || !crate::pointer::has_box(cx, el)
    {
        return false;
    }
    let rtl = crate::style::computed_style(cx, el).and_then(|s| s.value("direction")).as_deref() == Some("rtl");
    let forward = key == "ArrowDown" || key == if rtl { "ArrowLeft" } else { "ArrowRight" };
    let Some(next) = neighbour(cx, el, forward) else { return false };
    crate::focus::focus_as(cx, next, FocusType::Script);
    crate::keyboard::simulated_click(cx, next, mods);
    true
}

/// Blink `FindNextFocusableRadioButtonInGroup` с заворотом: ближайшая по ходу, иначе самая
/// дальняя против хода.
fn neighbour<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, forward: bool) -> Option<Gc<'s, Node>> {
    let root = root_of(cx, el);
    let (mut first, mut before, mut after, mut last) = (None, None, None, None);
    let mut passed = false;
    let mut cur = next_in_tree(cx, root, root);
    while let Some(n) = cur {
        if Gc::ptr_eq(n, el) {
            passed = true;
        } else if is_radio(cx, n) && same_name_and_form(cx, el, n) && crate::focus::focusable_by_layout(cx, n) {
            if passed {
                after = after.or(Some(n));
                last = Some(n);
            } else {
                first = first.or(Some(n));
                before = Some(n);
            }
        }
        cur = next_in_tree(cx, n, root);
    }
    if forward { after.or(first) } else { before.or(last) }
}

/// Запись группы `el` в списке документа: место и кнопка. Собранные ячейки уходят.
fn entry<'s>(cx: &mut Scope<'s, '_>, list: &MemberVec<LastFocused>, el: Gc<'s, Node>) -> Option<(usize, Gc<'s, Node>)> {
    let mut i = 0;
    while let Some(slot) = list.get(cx, i) {
        let Some(b) = slot.el.get(cx) else {
            list.remove(cx, i);
            continue;
        };
        if Gc::ptr_eq(b, el) {
            return Some((i, b));
        }
        let (ra, rb) = (root_of(cx, el), root_of(cx, b));
        if Gc::ptr_eq(ra, rb) && same_name_and_form(cx, el, b) {
            return Some((i, b));
        }
        i += 1;
    }
    None
}

/// `el` получил фокус (Blink `RadioButtonGroup::UpdateLastFocusedState`).
pub(crate) fn focused<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, el: Gc<'s, Node>) {
    if !is_radio(cx, el) || !has_name(cx, el) {
        return;
    }
    let rare = doc.ensure_rare(cx);
    if let Some((i, _)) = entry(cx, &rare.radio_focus, el) {
        rare.radio_focus.remove(cx, i);
    }
    let slot = Gc::new(cx, LastFocused { el: WeakMember::empty() });
    slot.el.set(cx, Some(el));
    rare.radio_focus.push(cx, slot);
}

/// Последняя в фокусе кнопка группы `el` (Blink `LastFocusedButtonForGroup`).
pub(crate) fn last_focused<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if !has_name(cx, el) {
        return None;
    }
    let rare = doc_of(cx, el)?.rare(cx)?;
    entry(cx, &rare.radio_focus, el).map(|(_, b)| b)
}

/// В группе `el` отмечена кнопка: последняя в фокусе забыта (Blink `UpdateCheckedState`).
pub(crate) fn group_checked<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(rare) = doc_of(cx, el).and_then(|d| d.rare(cx)) else { return };
    if let Some((i, _)) = entry(cx, &rare.radio_focus, el) {
        rare.radio_focus.remove(cx, i);
    }
}

/// Атрибут `checked` поставлен (`on`) или снят: без грязного флага меняется и отметка (Blink
/// `HTMLInputElement::ParseAttribute`).
pub(crate) fn checked_attr<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, on: bool) {
    if !is_radio(cx, el) || crate::forms::state(cx, el).dirty_checked {
        return;
    }
    if on { group_checked(cx, el) } else { forget(cx, el) }
}

/// `el` снята с отметки или вышла из группы (имя, тип, форма): последней в фокусе она больше не считается.
pub(crate) fn forget<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    forget_if(cx, el, |_, b| Gc::ptr_eq(b, el));
}

/// Поддерево `child` снято: его кнопки вышли из групп, кроме кнопок ушедшей вместе с ними формы
/// (Blink: группы формы хранит сама форма).
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, child: Gc<'s, Node>) {
    forget_if(cx, child, |cx, b| {
        crate::shadow::host_including_ancestor(cx, child, b)
            && !form_owner(cx, b).is_some_and(|f| crate::shadow::host_including_ancestor(cx, child, f))
    });
}

fn forget_if<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    mut gone: impl FnMut(&mut Scope<'s, '_>, Gc<'s, Node>) -> bool,
) {
    let Some(rare) = doc_of(cx, node).and_then(|d| d.rare(cx)) else { return };
    let mut i = 0;
    while let Some(slot) = rare.radio_focus.get(cx, i) {
        if slot.el.get(cx).is_none_or(|b| gone(cx, b)) {
            rare.radio_focus.remove(cx, i);
        } else {
            i += 1;
        }
    }
}
