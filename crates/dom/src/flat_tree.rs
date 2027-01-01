//! Плоское дерево (Blink `FlatTreeTraversal`): дети хозяина — дети его корня, дети слота —
//! назначенные узлы, без них — запасное содержимое. Вне дерева — неназначенные дети хозяина и
//! запасное содержимое занятого слота; сам теневой корень узлом дерева не бывает.
//! Чистый обход без кэша.
#![forbid(unsafe_code)]

use crate::node::Node;
use crate::{shadow, slots};
use untra_js::{Gc, Scope};

/// Blink `TraverseParent`.
pub fn parent<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let p = n.parent(cx)?;
    if p.is_shadow_root() {
        return shadow::host_of(cx, p);
    }
    if shadow::root_at(cx, p).is_some() {
        return slots::assigned_slot(cx, n);
    }
    if slots::first_assigned(cx, p).is_some() {
        return None;
    }
    Some(p)
}

/// Blink `TraverseFirstChild`.
pub fn first_child<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if let Some(root) = shadow::root_at(cx, n) {
        return root.first_child(cx);
    }
    match slots::first_assigned(cx, n) {
        Some(a) => Some(a),
        None => n.first_child(cx),
    }
}

/// Blink `TraverseNextSibling`; у узла вне плоского дерева — `None`.
pub fn next_sibling<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let p = n.parent(cx)?;
    if shadow::root_at(cx, p).is_some() {
        let slot = slots::assigned_slot(cx, n)?;
        return slots::next_assigned(cx, slot, n);
    }
    n.next_sibling(cx)
}

/// Следующий узел поддерева `root` в порядке плоского дерева (Blink `Next`).
pub fn next<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if let Some(c) = first_child(cx, n) {
        return Some(c);
    }
    let mut cur = n;
    while !Gc::ptr_eq(cur, root) {
        if let Some(s) = next_sibling(cx, cur) {
            return Some(s);
        }
        cur = parent(cx, cur)?;
    }
    None
}
