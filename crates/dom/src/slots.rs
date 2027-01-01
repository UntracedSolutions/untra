//! Слоты (DOM «slots»; Blink `SlotAssignment`, `HTMLSlotElement`). Назначение — функция дерева;
//! поиск слота по имени — карта корня, как Blink `TreeOrderedMap` (с её кэшем первого слота и
//! счётчиком), список назначенных слоту узлов кэшируется до смены версии дерева. Хуки вставки,
//! удаления и смены атрибутов ставят `slotchange` в тех же случаях, что Blink.
#![forbid(unsafe_code)]

use crate::microtask::Waiting;
use crate::node::{Node, next_in_tree, root_of, tree_version};
use crate::shadow;
use untra_bindings::{AssignedNodesOptions, ElementOrText, HTMLSlotElementMethods};
use untra_js::{AnyGc, Fallible, Gc, GcCell, Member, MemberVec, Root, Scope, Trace, event_loop};

use crate::Dom;

/// Состояние слотов узла (поля `slot`, `manual`, `signaled` — см. [`shadow::ShadowLinks`]).
#[derive(Trace)]
pub(crate) struct SlotData {
    /// DOM «manual slot assignment» — у узла.
    slot: Member<Node>,
    /// DOM «manually assigned nodes» — у слота.
    manual: MemberVec<Node>,
    /// Слот уже ждёт `slotchange` (Blink `slotchange_event_enqueued_`).
    #[no_trace]
    signaled: Waiting,
    /// DOM «signal slots» — у документа текущего окна.
    pending: MemberVec<Node>,
    /// Карта имён слотов — у теневого корня (Blink `SlotAssignment::slot_map_`).
    map: Member<SlotMap>,
    /// Назначенные слоту узлы при версии дерева `cache_ver` — у слота.
    cache: Member<Bag>,
    cache_ver: GcCell<u64>,
    /// Номер узла в кэше назначенных его слоту (подсказка, проверяется).
    pos: GcCell<usize>,
}

/// Запись карты имён (Blink `TreeOrderedMap::MapEntry`): число добавленных слотов с этим
/// именем и кэш первого из них в порядке дерева.
#[derive(Trace)]
struct NameEntry {
    name: String,
    count: GcCell<u32>,
    first: Member<Node>,
}

#[derive(Trace)]
struct SlotMap {
    v: MemberVec<NameEntry>,
}

/// Список узлов в куче (`Gc` в контейнерах Rust не хранятся).
#[derive(Trace)]
pub(crate) struct Bag {
    v: MemberVec<Node>,
}

fn bag<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, Bag> {
    Gc::new(cx, Bag { v: MemberVec::new() })
}

fn data<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, SlotData>> {
    shadow::links(cx, n)?.slots.get(cx)
}

fn ensure_data<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Gc<'s, SlotData> {
    let links = shadow::ensure_links(cx, n);
    if let Some(d) = links.slots.get(cx) {
        return d;
    }
    let d = Gc::new(
        cx,
        SlotData {
            slot: Member::empty(),
            manual: MemberVec::new(),
            signaled: Waiting::default(),
            pending: MemberVec::new(),
            map: Member::empty(),
            cache: Member::empty(),
            cache_ver: GcCell::new(u64::MAX),
            pos: GcCell::new(0),
        },
    );
    links.slots.set(cx, Some(d));
    d
}

/// DOM «slottable».
fn slotable(n: &Node) -> bool {
    n.is_element() || n.is_text()
}

/// Значение атрибута без пространства имён; нет — пустая строка.
fn attr<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, name: &str) -> String {
    if !n.is_element() {
        return String::new();
    }
    n.with_attrs(cx, |a| {
        a.iter().find(|x| x.name.ns == html5ever::ns!() && &*x.name.local == name).map(|x| x.value.clone()).unwrap_or_default()
    })
}

/// Blink `HTMLSlotElement::SupportsAssignment`: теневой корень слота.
fn slot_root<'s>(cx: &mut Scope<'s, '_>, slot: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if !slot.is_html_element("slot") {
        return None;
    }
    Some(root_of(cx, slot)).filter(|r| r.is_shadow_root())
}

fn map_of<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> Gc<'s, SlotMap> {
    let d = ensure_data(cx, root);
    if let Some(m) = d.map.get(cx) {
        return m;
    }
    let m = Gc::new(cx, SlotMap { v: MemberVec::new() });
    d.map.set(cx, Some(m));
    m
}

fn entry<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, name: &str) -> Option<(usize, Gc<'s, NameEntry>)> {
    let m = data(cx, root)?.map.get(cx)?;
    (0..m.v.len(cx)).find_map(|i| m.v.get(cx, i).filter(|e| e.name == name).map(|e| (i, e)))
}

/// Blink `TreeOrderedMap::Add`.
fn map_add<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, name: &str, slot: Gc<'s, Node>) {
    if let Some((_, e)) = entry(cx, root, name) {
        e.first.set(cx, None);
        let c = e.count.get(cx);
        e.count.set(cx, c + 1);
        return;
    }
    let m = map_of(cx, root);
    let e = Gc::new(cx, NameEntry { name: name.to_owned(), count: GcCell::new(1), first: Member::empty() });
    e.first.set(cx, Some(slot));
    m.v.push(cx, e);
}

/// Blink `TreeOrderedMap::Remove` (упорядоченного списка у карты слотов нет).
fn map_remove<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, name: &str, slot: Gc<'s, Node>) {
    let Some((i, e)) = entry(cx, root, name) else { return };
    let c = e.count.get(cx);
    if c <= 1 {
        map_of(cx, root).v.remove(cx, i);
        return;
    }
    if e.first.get(cx).is_some_and(|f| Gc::ptr_eq(f, slot)) {
        e.first.set(cx, None);
    }
    e.count.set(cx, c - 1);
}

/// Blink `GetCachedFirstSlotWithoutAccessingNodeTree`.
fn map_cached<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, name: &str) -> Option<Gc<'s, Node>> {
    entry(cx, root, name)?.1.first.get(cx)
}

/// Слот корня с именем `name` (Blink `SlotAssignment::FindSlotByName`, `TreeOrderedMap::Get`):
/// имени нет в карте — `None`; кэш пуст — первый такой слот в порядке дерева, не нашёлся —
/// запись снимается.
fn slot_by_name<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, name: &str) -> Option<Gc<'s, Node>> {
    let (i, e) = entry(cx, root, name)?;
    if let Some(f) = e.first.get(cx) {
        return Some(f);
    }
    let mut cur = next_in_tree(cx, root, root);
    while let Some(n) = cur {
        if n.is_html_element("slot") && attr(cx, n, "name") == name {
            e.first.set(cx, Some(n));
            return Some(n);
        }
        cur = next_in_tree(cx, n, root);
    }
    map_of(cx, root).v.remove(cx, i);
    None
}

/// DOM «assigned slot» (Blink `Node::AssignedSlot`), в том числе в закрытом корне.
pub(crate) fn assigned_slot<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if !slotable(&n) {
        return None;
    }
    let host = n.parent(cx)?;
    let root = shadow::root_at(cx, host)?;
    if root.is_manual() {
        let slot = data(cx, n)?.slot.get(cx)?;
        return slot_root(cx, slot).is_some_and(|r| Gc::ptr_eq(r, root)).then_some(slot);
    }
    let name = attr(cx, n, "slot");
    slot_by_name(cx, root, &name)
}

/// `assignedSlot` (Blink `assignedSlotForBinding`): только в открытом корне.
pub(crate) fn open_assigned_slot<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let host = n.parent(cx)?;
    shadow::open_root(cx, host)?;
    assigned_slot(cx, n)
}

/// DOM «find slottables»: назначенные слоту узлы — в `out`.
fn push_assigned<'s>(cx: &mut Scope<'s, '_>, slot: Gc<'s, Node>, out: Gc<'s, Bag>) {
    let Some(root) = slot_root(cx, slot) else { return };
    let Some(host) = shadow::host_of(cx, root) else { return };
    if root.is_manual() {
        let Some(d) = data(cx, slot) else { return };
        let mut i = 0;
        while let Some(n) = d.manual.get(cx, i) {
            if n.parent(cx).is_some_and(|p| Gc::ptr_eq(p, host)) {
                out.v.push(cx, n);
            }
            i += 1;
        }
        return;
    }
    let name = attr(cx, slot, "name");
    if !slot_by_name(cx, root, &name).is_some_and(|s| Gc::ptr_eq(s, slot)) {
        return;
    }
    let mut c = host.first_child(cx);
    while let Some(n) = c {
        if slotable(&n) && attr(cx, n, "slot") == name {
            out.v.push(cx, n);
        }
        c = n.next_sibling(cx);
    }
}

/// Назначенные слоту узлы; список кэшируется у слота до смены версии дерева.
fn assigned<'s>(cx: &mut Scope<'s, '_>, slot: Gc<'s, Node>) -> Gc<'s, Bag> {
    let d = ensure_data(cx, slot);
    let v = tree_version();
    if d.cache_ver.get(cx) == v
        && let Some(b) = d.cache.get(cx)
    {
        return b;
    }
    let out = bag(cx);
    push_assigned(cx, slot, out);
    d.cache.set(cx, Some(out));
    d.cache_ver.set(cx, v);
    out
}

/// Первый назначенный слоту узел; не слот теневого дерева — `None`.
pub(crate) fn first_assigned<'s>(cx: &mut Scope<'s, '_>, slot: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if !slot.is_html_element("slot") {
        return None;
    }
    let first = assigned(cx, slot).v.get(cx, 0)?;
    ensure_data(cx, first).pos.set(cx, 0);
    Some(first)
}

/// Назначенный слоту узел после `n` (номер `n` в списке — из подсказки, иначе поиском).
pub(crate) fn next_assigned<'s>(cx: &mut Scope<'s, '_>, slot: Gc<'s, Node>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let list = assigned(cx, slot);
    let hint = ensure_data(cx, n).pos.get(cx);
    let i = if list.v.get(cx, hint).is_some_and(|x| Gc::ptr_eq(x, n)) { hint } else { index_of(cx, &list.v, n)? };
    let next = list.v.get(cx, i + 1)?;
    ensure_data(cx, next).pos.set(cx, i + 1);
    Some(next)
}

/// Дети слота в плоском дереве (Blink `flat_tree_children_`): назначенные, без них — запасные.
fn push_content<'s>(cx: &mut Scope<'s, '_>, slot: Gc<'s, Node>, out: Gc<'s, Bag>) {
    push_assigned(cx, slot, out);
    if !out.v.is_empty(cx) {
        return;
    }
    let mut c = slot.first_child(cx);
    while let Some(n) = c {
        if slotable(&n) {
            out.v.push(cx, n);
        }
        c = n.next_sibling(cx);
    }
}

/// Blink `FlattenedAssignedNodes` (вложенные слоты раскрываются; без рекурсии).
fn push_flattened<'s>(cx: &mut Scope<'s, '_>, slot: Gc<'s, Node>, out: Gc<'s, Bag>) {
    let stack = bag(cx);
    let mut cur = Some(slot);
    while let Some(n) = cur {
        if slot_root(cx, n).is_some() {
            let part = bag(cx);
            push_content(cx, n, part);
            for i in (0..part.v.len(cx)).rev() {
                if let Some(x) = part.v.get(cx, i) {
                    stack.v.push(cx, x);
                }
            }
        } else if !Gc::ptr_eq(n, slot) {
            out.v.push(cx, n);
        }
        let len = stack.v.len(cx);
        cur = if len == 0 { None } else { stack.v.get(cx, len - 1) };
        if len != 0 {
            stack.v.remove(cx, len - 1);
        }
    }
}

fn for_binding<'s>(cx: &mut Scope<'s, '_>, slot: Gc<'s, Node>, flatten: bool, elements: bool) -> Vec<AnyGc<'s>> {
    let out = bag(cx);
    if flatten {
        push_flattened(cx, slot, out);
    } else {
        push_assigned(cx, slot, out);
    }
    (0..out.v.len(cx)).filter_map(|i| out.v.get(cx, i)).filter(|n| !elements || n.is_element()).map(Into::into).collect()
}

fn index_of<'s>(cx: &mut Scope<'s, '_>, v: &MemberVec<Node>, n: Gc<'s, Node>) -> Option<usize> {
    (0..v.len(cx)).find(|&i| v.get(cx, i).is_some_and(|x| Gc::ptr_eq(x, n)))
}

/// Blink `HTMLSlotElement::Assign`: повторы — один раз; слоты, чьё назначение изменилось,
/// получают `slotchange`: сначала слоты корня этого слота в порядке дерева, затем прочие.
fn assign<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>, nodes: Vec<ElementOrText<'s, Dom>>) {
    let own = ensure_data(cx, this);
    if nodes.is_empty() && own.manual.is_empty(cx) {
        return;
    }
    let added = bag(cx);
    let changed = bag(cx);
    let mut updated = false;
    for n in nodes {
        let (ElementOrText::Element(n) | ElementOrText::Text(n)) = n;
        // Узел уже в новом списке — его слот уже этот.
        let d = ensure_data(cx, n);
        match d.slot.get(cx) {
            Some(prev) if Gc::ptr_eq(prev, this) => {
                if index_of(cx, &added.v, n).is_none() {
                    added.v.push(cx, n);
                }
                continue;
            }
            Some(prev) => {
                let p = ensure_data(cx, prev);
                if let Some(i) = index_of(cx, &p.manual, n) {
                    p.manual.remove(cx, i);
                }
                if slot_root(cx, prev).is_some() && index_of(cx, &changed.v, prev).is_none() {
                    changed.v.push(cx, prev);
                }
            }
            None => {}
        }
        updated = true;
        d.slot.set(cx, Some(this));
        added.v.push(cx, n);
    }
    let len = added.v.len(cx);
    updated = updated
        || len != own.manual.len(cx)
        || (0..len).any(|i| match (added.v.get(cx, i), own.manual.get(cx, i)) {
            (Some(a), Some(b)) => !Gc::ptr_eq(a, b),
            _ => true,
        });
    let root = slot_root(cx, this);
    if updated {
        // Назначение изменилось: кэши назначенных и стили — по новой версии дерева.
        let edit = crate::node::bump_version();
        match root.and_then(|r| shadow::host_of(cx, r)) {
            Some(host) => crate::rendering::host_changed(cx, host, edit),
            None => edit.silent("слот вне тени никого не показывает"),
        }
        for i in (0..own.manual.len(cx)).rev() {
            let Some(old) = own.manual.get(cx, i) else { continue };
            if index_of(cx, &added.v, old).is_none() {
                ensure_data(cx, old).slot.set(cx, None);
            }
            own.manual.remove(cx, i);
        }
        for i in 0..len {
            if let Some(n) = added.v.get(cx, i) {
                own.manual.push(cx, n);
            }
        }
        if root.is_some() {
            changed.v.push(cx, this);
        }
    }
    if let Some(root) = root {
        let mut cur = next_in_tree(cx, root, root);
        while let Some(n) = cur {
            if changed.v.is_empty(cx) {
                break;
            }
            if let Some(i) = index_of(cx, &changed.v, n) {
                changed.v.remove(cx, i);
                signal(cx, n);
            }
            cur = next_in_tree(cx, n, root);
        }
    }
    for i in 0..changed.v.len(cx) {
        if let Some(n) = changed.v.get(cx, i) {
            signal(cx, n);
        }
    }
}

/// DOM «signal a slot change» (Blink `EnqueueSlotChangeEvent`): слот — в список документа
/// текущего окна, доставка — в микрозадаче «notify mutation observers» (`mutation.rs`) после
/// наблюдателей.
fn signal<'s>(cx: &mut Scope<'s, '_>, slot: Gc<'s, Node>) {
    let d = ensure_data(cx, slot);
    if d.signaled.is_set() {
        return;
    }
    let Some(w) = crate::node::current_window(cx) else {
        // Без окна общего списка нет: слот доставляет своя микрозадача.
        ensure_data(cx, slot).pending.push(cx, slot);
        let root = Root::new(slot);
        let ticket = d.signaled.start();
        event_loop::queue_native_microtask(cx, move |cx| {
            let _ticket = ticket;
            let slot = root.get(cx);
            if let Some(list) = take(cx, slot) {
                fire(cx, list);
            }
            Ok(())
        });
        return;
    };
    let doc = w.document(cx);
    ensure_data(cx, doc).pending.push(cx, slot);
    let queue = crate::mutation::queue_microtask(cx, w);
    d.signaled.join(&queue.queued);
}

/// «Notify mutation observers», шаг 3: список слотов `holder` снят до колбэков наблюдателей,
/// флаги ожидания сброшены (Blink `ClearSlotChangeEventEnqueued` — у всех до доставки).
pub(crate) fn take<'s>(cx: &mut Scope<'s, '_>, holder: Gc<'s, Node>) -> Option<Gc<'s, Bag>> {
    let list = data(cx, holder)?;
    if list.pending.is_empty(cx) {
        return None;
    }
    let slots = bag(cx);
    for i in 0..list.pending.len(cx) {
        if let Some(s) = list.pending.get(cx, i) {
            // После отброшенной микрозадачи слот встаёт в список ещё раз: событие — одно.
            let waiting = &ensure_data(cx, s).signaled;
            if waiting.is_marked() {
                waiting.clear();
                slots.v.push(cx, s);
            }
        }
    }
    while !list.pending.is_empty(cx) {
        let last = list.pending.len(cx) - 1;
        list.pending.remove(cx, last);
    }
    Some(slots)
}

/// «Notify mutation observers», шаг 6: `slotchange` слотам по порядку постановки.
pub(crate) fn fire<'s>(cx: &mut Scope<'s, '_>, slots: Gc<'s, Bag>) {
    for i in 0..slots.v.len(cx) {
        if let Some(s) = slots.v.get(cx, i) {
            crate::events::fire(cx, crate::events::Target::Node(s), "slotchange", true);
        }
    }
}

/// Узел — хозяин с дочерним узлом для слота с именем `name` (Blink `FindHostChildBySlotName`).
fn host_has_child<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, name: &str) -> bool {
    let Some(host) = shadow::host_of(cx, root) else { return false };
    let mut c = host.first_child(cx);
    while let Some(n) = c {
        if slotable(&n) && attr(cx, n, "slot") == name {
            return true;
        }
        c = n.next_sibling(cx);
    }
    false
}

/// Blink `SlotAssignment::DidAddSlotInternal`.
fn add_slot<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, slot: Gc<'s, Node>) {
    let name = attr(cx, slot, "name");
    let old = map_cached(cx, root, &name);
    map_add(cx, root, &name, slot);
    if slot_by_name(cx, root, &name).is_some_and(|n| Gc::ptr_eq(n, slot)) && host_has_child(cx, root, &name) {
        signal(cx, slot);
        if let Some(old) = old {
            signal(cx, old);
        }
    }
}

/// Blink `SlotAssignment::DidRemoveSlotInternal` (`name` — имя, под которым слот в карте).
fn remove_slot<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, slot: Gc<'s, Node>, name: &str) {
    let Some(old) = map_cached(cx, root, name) else { return };
    map_remove(cx, root, name, slot);
    let new = slot_by_name(cx, root, name);
    if Gc::ptr_eq(old, slot) && host_has_child(cx, root, name) {
        signal(cx, slot);
        if let Some(new) = new {
            signal(cx, new);
        }
    }
}

/// Blink `HTMLSlotElement::HasAssignedNodesSlow`.
fn has_assigned_slow<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, slot: Gc<'s, Node>) -> bool {
    let name = attr(cx, slot, "name");
    slot_by_name(cx, root, &name).is_some_and(|s| Gc::ptr_eq(s, slot)) && host_has_child(cx, root, &name)
}

/// Blink `Node::CheckSlotChange` (сигнал): слот, которому назначен `child`, или слот-родитель
/// без назначенных, у которого `child` — запасное содержимое.
fn check_change<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    if !slotable(&child) {
        return;
    }
    if let Some(root) = shadow::root_at(cx, parent) {
        let slot = if root.is_manual() {
            data(cx, child).and_then(|d| d.slot.get(cx)).filter(|s| slot_root(cx, *s).is_some_and(|r| Gc::ptr_eq(r, root)))
        } else {
            let name = attr(cx, child, "slot");
            slot_by_name(cx, root, &name)
        };
        if let Some(slot) = slot {
            signal(cx, slot);
        }
    } else if parent.is_html_element("slot")
        && let Some(root) = slot_root(cx, parent)
        && !has_assigned_slow(cx, root, parent)
    {
        signal(cx, parent);
    }
}

/// Слоты поддерева `top` в порядке дерева (без вложенных теневых деревьев).
fn slots_in<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Node>) -> Gc<'s, Bag> {
    let out = bag(cx);
    let mut cur = Some(top);
    while let Some(n) = cur {
        if n.is_html_element("slot") {
            out.v.push(cx, n);
        }
        cur = next_in_tree(cx, n, top);
    }
    out
}

/// Шаги вставки `child` в `parent` (`node::insert`, после связывания): слоты поддерева входят
/// в карту корня (Blink `HTMLSlotElement::InsertedInto` → `DidAddSlot`), затем
/// `CheckSlotChangeAfterInserted`.
pub(crate) fn inserted<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    if !shadow::any() {
        return;
    }
    let root = root_of(cx, parent);
    if root.is_shadow_root() && !root.is_manual() && child.is_element() {
        let list = slots_in(cx, child);
        for i in 0..list.v.len(cx) {
            if let Some(s) = list.v.get(cx, i) {
                add_slot(cx, root, s);
            }
        }
    }
    check_change(cx, parent, child);
}

/// Шаг удаления до отсоединения (Blink `CheckSlotChangeBeforeRemoved`).
pub(crate) fn before_remove<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    if shadow::any() {
        check_change(cx, parent, child);
    }
}

/// Шаг удаления после отсоединения: слоты снятого поддерева уходят из карты корня `root`
/// (Blink `HTMLSlotElement::RemovedFrom` → `DidRemoveSlot`).
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, child: Gc<'s, Node>) {
    if !root.is_shadow_root() || !child.is_element() {
        return;
    }
    let list = slots_in(cx, child);
    for i in 0..list.v.len(cx) {
        let Some(s) = list.v.get(cx, i) else { continue };
        if root.is_manual() {
            if data(cx, s).is_some_and(|d| !d.manual.is_empty(cx)) {
                signal(cx, s);
            }
        } else {
            let name = attr(cx, s, "name");
            remove_slot(cx, root, s, &name);
        }
    }
}

/// Смена атрибута `slot` у ребёнка хозяина или `name` у слота теневого дерева (Blink
/// `Element::AttributeChanged` → `DidChangeHostChildSlotName`, `HTMLSlotElement::AttributeChanged`
/// → `DidRenameSlot`). `old` — прежнее значение, новое уже записано.
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &html5ever::QualName, old: Option<&str>) {
    if !shadow::any() || name.ns != html5ever::ns!() {
        return;
    }
    let new = el.with_attrs(cx, |a| a.iter().find(|x| x.name == *name).map(|x| x.value.clone()));
    if old == new.as_deref() {
        return;
    }
    let (old, new) = (old.unwrap_or_default(), new.unwrap_or_default());
    match &*name.local {
        "slot" => {
            let Some(root) = el.parent(cx).and_then(|p| shadow::root_at(cx, p)) else { return };
            if let Some(s) = slot_by_name(cx, root, old) {
                signal(cx, s);
            }
            if let Some(s) = slot_by_name(cx, root, &new) {
                signal(cx, s);
            }
        }
        "name" if el.is_html_element("slot") => {
            let Some(root) = slot_root(cx, el) else { return };
            remove_slot(cx, root, el, old);
            add_slot(cx, root, el);
        }
        _ => {}
    }
}

impl HTMLSlotElementMethods<Dom> for Node {
    fn assigned_nodes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: AssignedNodesOptions) -> Vec<AnyGc<'s>> {
        for_binding(cx, this, options.flatten, false)
    }

    fn assigned_elements<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: AssignedNodesOptions) -> Vec<AnyGc<'s>> {
        for_binding(cx, this, options.flatten, true)
    }

    fn assign<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, nodes: Vec<ElementOrText<'s, Dom>>) -> Fallible<()> {
        assign(cx, this, nodes);
        Ok(())
    }
}
