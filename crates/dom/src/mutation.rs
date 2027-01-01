//! `MutationObserver` и `MutationRecord` (DOM §4.3). Регистрации наблюдателей —
//! в редких данных узла (`NodeRare::observers`: узел держит наблюдателя, наблюдатель
//! узлы — слабыми ячейками). Записи ставятся из шагов изменения дерева
//! (`tree.rs`, `element.rs`, `range.rs`), только когда наблюдатель когда-либо
//! создавался (`observing`): иначе цена нулевая. Доставка — нативная микрозадача
//! «notify mutation observers» (`event_loop::queue_native_microtask`), одна на пачку.

use crate::collections::NodeList;
use crate::microtask::Waiting;
use crate::node::{Node, current_window};
use crate::{Dom, Window};
use std::cell::Cell;
use untra_bindings::{
    MutationObserverInit, MutationObserverMethods, MutationRecordMethods,
};
use untra_js::{
    AnyGc, Error, Fallible, Gc, JsFunction, JsObject, JsValue, Member, MemberVec, Root,
    Scope, Trace, TracedRef, WeakMember, Wrappable, WrapperSlot, event_loop,
};

thread_local! {
    static NEXT_ID: Cell<u64> = const { Cell::new(0) };
    /// Создавался ли когда-нибудь наблюдатель (до первого — хуки изменения ничего не делают).
    static OBSERVED: Cell<bool> = const { Cell::new(false) };
    /// Ячейки списков наблюдателей, пройденные при снятии регистраций и уборке.
    static SLOTS: Cell<u64> = const { Cell::new(0) };
}

/// Длина списка узлов, до которой собранные узлы не ищутся.
const SWEEP_MIN: usize = 32;

/// Ячейки узлов, пройденные на потоке доставкой, `disconnect`, повторным `observe` и уборкой:
/// доставка без транзитных регистраций не проходит ни одной.
pub fn observer_slot_visits_for_testing() -> u64 {
    SLOTS.get()
}

fn count_slots(n: usize) {
    SLOTS.set(SLOTS.get() + n as u64);
}

pub(crate) fn observing() -> bool {
    OBSERVED.with(Cell::get)
}

/// Параметры наблюдения (DOM `MutationObserverInit` после нормализации).
#[derive(Clone, Default)]
pub(crate) struct Options {
    child_list: bool,
    attributes: bool,
    character_data: bool,
    subtree: bool,
    attribute_old: bool,
    character_old: bool,
    filter: Option<Vec<String>>,
}

/// Регистрация наблюдателя на узле (в том числе «transient registered observer»).
#[derive(Trace)]
pub struct Registration {
    observer: Member<MutationObserver>,
    source: Member<Registration>,
    #[no_trace]
    opts: Options,
    #[no_trace]
    transient: bool,
}

/// Слабая ячейка узла в списке наблюдателя.
#[derive(Trace)]
pub struct NodeSlot {
    n: WeakMember<Node>,
}

#[derive(Trace)]
pub struct MutationObserver {
    wrapper: WrapperSlot,
    callback: TracedRef,
    /// Очередь записей и списки узлов — в сменных держателях: разбор целиком за один
    /// проход (без `remove(0)`), очистка — новым держателем.
    records: Member<RecBag>,
    nodes: Member<SlotBag>,
    /// Узлы с транзитными регистрациями — отдельно (Blink `transient_registration_nodes_`):
    /// доставка снимает только их.
    transients: Member<SlotBag>,
    /// Длина `nodes`, при которой из него убираются собранные узлы.
    #[no_trace]
    sweep_at: Cell<usize>,
    /// Стоит в очереди ожидающих окна (или имеет свою микрозадачу).
    #[no_trace]
    pending: Waiting,
    /// Порядок создания (доставка — по возрастанию, как DOM «mutation observers»).
    #[no_trace]
    id: u64,
}

impl Wrappable for MutationObserver {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "MutationObserver"
    }
}

#[derive(Trace)]
pub struct RecBag {
    v: MemberVec<MutationRecord>,
}

#[derive(Trace)]
pub struct SlotBag {
    v: MemberVec<NodeSlot>,
}

impl SlotBag {
    fn empty<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, SlotBag> {
        Gc::new(cx, SlotBag { v: MemberVec::new() })
    }
}

impl MutationObserver {
    fn records<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, RecBag> {
        self.records.get(cx).expect("очередь записей")
    }

    /// Забирает очередь целиком (на её месте — пустая).
    fn take_records_bag<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, RecBag> {
        let old = self.records(cx);
        let fresh = Gc::new(cx, RecBag { v: MemberVec::new() });
        self.records.set(cx, Some(fresh));
        old
    }
}

/// Временный список узлов (`Gc` в `Vec` запрещён).
#[derive(Trace)]
pub struct NodeBag {
    pub(crate) v: MemberVec<Node>,
}

/// Узлы записи: ничего, один или список.
#[derive(Clone, Copy)]
pub(crate) enum Nodes<'s> {
    None,
    One(Gc<'s, Node>),
    Bag(Gc<'s, NodeBag>),
}

/// Дети `parent` во временном списке.
pub(crate) fn children_bag<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>) -> Gc<'s, NodeBag> {
    let b = Gc::new(cx, NodeBag { v: MemberVec::new() });
    let mut c = parent.first_child(cx);
    while let Some(ch) = c {
        b.v.push(cx, ch);
        c = ch.next_sibling(cx);
    }
    b
}

#[derive(Default)]
struct RecData {
    kind: &'static str,
    name: Option<String>,
    ns: Option<String>,
    old: Option<String>,
}

#[derive(Trace)]
pub struct MutationRecord {
    wrapper: WrapperSlot,
    target: Member<Node>,
    added: Member<NodeList>,
    removed: Member<NodeList>,
    prev: Member<Node>,
    next: Member<Node>,
    #[no_trace]
    d: RecData,
}

impl Wrappable for MutationRecord {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "MutationRecord"
    }
}

fn static_list<'s>(cx: &mut Scope<'s, '_>, nodes: Nodes<'s>) -> Gc<'s, NodeList> {
    let l = NodeList::new_static(cx);
    match nodes {
        Nodes::None => {}
        Nodes::One(n) => l.push_static(cx, n),
        Nodes::Bag(b) => {
            let mut i = 0;
            while let Some(n) = b.v.get(cx, i) {
                l.push_static(cx, n);
                i += 1;
            }
        }
    }
    l
}

/// Что изменилось (DOM «queue a mutation record»).
pub(crate) enum Kind<'a> {
    ChildList,
    /// Имя, пространство и старое значение.
    Attributes(&'a str, Option<&'a str>, Option<String>),
    CharacterData(String),
}

/// DOM «queue a mutation record».
pub(crate) fn queue<'s>(
    cx: &mut Scope<'s, '_>,
    kind: Kind<'_>,
    target: Gc<'s, Node>,
    added: Nodes<'s>,
    removed: Nodes<'s>,
    prev: Option<Gc<'s, Node>>,
    next: Option<Gc<'s, Node>>,
) {
    if !observing() {
        return;
    }
    let who = Gc::new(cx, ObserverBag { v: MemberVec::new() });
    let mut want_old: Vec<bool> = Vec::new();
    let mut node = Some(target);
    while let Some(n) = node {
        if let Some(rare) = n.rare(cx) {
            let mut i = 0;
            while let Some(reg) = rare.observers.get(cx, i) {
                i += 1;
                let o = &reg.opts;
                if !Gc::ptr_eq(n, target) && !o.subtree {
                    continue;
                }
                let (ok, old) = match &kind {
                    Kind::ChildList => (o.child_list, false),
                    Kind::Attributes(name, ns, _) => (
                        o.attributes
                            && o.filter.as_ref().is_none_or(|f| {
                                ns.is_none() && f.iter().any(|x| x == name)
                            }),
                        o.attribute_old,
                    ),
                    Kind::CharacterData(_) => (o.character_data, o.character_old),
                };
                if !ok {
                    continue;
                }
                let Some(obs) = reg.observer.get(cx) else { continue };
                let mut idx = None;
                let mut k = 0;
                while let Some(x) = who.v.get(cx, k) {
                    if Gc::ptr_eq(x, obs) {
                        idx = Some(k);
                        break;
                    }
                    k += 1;
                }
                let idx = idx.unwrap_or_else(|| {
                    who.v.push(cx, obs);
                    want_old.push(false);
                    want_old.len() - 1
                });
                want_old[idx] |= old;
            }
        }
        node = n.parent(cx);
    }
    for (idx, old) in want_old.iter().enumerate() {
        let Some(obs) = who.v.get(cx, idx) else { continue };
        let mut d = RecData::default();
        match &kind {
            Kind::ChildList => d.kind = "childList",
            Kind::Attributes(name, ns, oldv) => {
                d.kind = "attributes";
                d.name = Some((*name).to_string());
                d.ns = ns.map(str::to_string);
                d.old = if *old { oldv.clone() } else { None };
            }
            Kind::CharacterData(oldv) => {
                d.kind = "characterData";
                d.old = if *old { Some(oldv.clone()) } else { None };
            }
        }
        let rec = Gc::new(
            cx,
            MutationRecord {
                wrapper: WrapperSlot::new(),
                target: Member::empty(),
                added: Member::empty(),
                removed: Member::empty(),
                prev: Member::empty(),
                next: Member::empty(),
                d,
            },
        );
        rec.target.set(cx, Some(target));
        let (a, r) = (static_list(cx, added), static_list(cx, removed));
        rec.added.set(cx, Some(a));
        rec.removed.set(cx, Some(r));
        rec.prev.set(cx, prev);
        rec.next.set(cx, next);
        obs.records(cx).v.push(cx, rec);
        schedule(cx, obs);
    }
}

#[derive(Trace)]
pub struct ObserverBag {
    pub(crate) v: MemberVec<MutationObserver>,
}

/// DOM «pending mutation observers» и «mutation observer microtask queued» окна (Blink
/// `MutationObserverAgentData`): отдельный объект, чтобы окно без наблюдателей не росло.
#[derive(Trace)]
pub(crate) struct MutationQueue {
    pending: Member<ObserverBag>,
    #[no_trace]
    pub(crate) queued: Waiting,
}

fn ensure_queue<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, MutationQueue> {
    if let Some(q) = w.mutation_queue.get(cx) {
        return q;
    }
    let q = Gc::new(cx, MutationQueue { pending: Member::empty(), queued: Waiting::default() });
    w.mutation_queue.set(cx, Some(q));
    q
}

/// DOM «queue a mutation observer microtask»: наблюдатель — в ожидающие, микрозадача — одна.
fn schedule<'s>(cx: &mut Scope<'s, '_>, obs: Gc<'s, MutationObserver>) {
    if obs.pending.is_set() {
        return;
    }
    let Some(w) = current_window(cx) else {
        // Без окна общего списка нет: микрозадача доставит этого наблюдателя.
        let root = Root::new(obs);
        let ticket = obs.pending.start();
        event_loop::queue_native_microtask(cx, move |cx| {
            let _ticket = ticket;
            let mo = root.get(cx);
            mo.pending.clear();
            deliver(cx, mo);
            Ok(())
        });
        return;
    };
    let queue = ensure_queue(cx, w);
    let bag = match queue.pending.get(cx) {
        Some(b) => b,
        None => {
            let b = Gc::new(cx, ObserverBag { v: MemberVec::new() });
            queue.pending.set(cx, Some(b));
            b
        }
    };
    bag.v.push(cx, obs);
    obs.pending.join(&queue_microtask(cx, w).queued);
}

/// DOM «queue a mutation observer microtask» окна `w`: одна на пачку наблюдателей и слотов.
pub(crate) fn queue_microtask<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, MutationQueue> {
    let queue = ensure_queue(cx, w);
    if queue.queued.is_set() {
        return queue;
    }
    let ticket = queue.queued.start();
    let root = Root::new(w);
    event_loop::queue_native_microtask(cx, move |cx| {
        let _ticket = ticket;
        let w = root.get(cx);
        notify(cx, w);
        Ok(())
    });
    queue
}

/// DOM «notify mutation observers»: наблюдатели, затем `slotchange` слотов, снятых до колбэков.
fn notify<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let queue = ensure_queue(cx, w);
    queue.queued.clear();
    let set = queue.pending.get(cx);
    queue.pending.set(cx, None);
    let doc = w.document(cx);
    let slots = crate::slots::take(cx, doc);
    if let Some(set) = set {
        // Доставка в порядке создания наблюдателей.
        let mut order: Vec<(u64, usize)> = Vec::new();
        let mut k = 0;
        while let Some(m) = set.v.get(cx, k) {
            order.push((m.id, k));
            k += 1;
        }
        order.sort_unstable();
        // После отброшенной микрозадачи наблюдатель встаёт в список ещё раз.
        order.dedup_by_key(|(id, _)| *id);
        for (_, idx) in order {
            let Some(mo) = set.v.get(cx, idx) else { continue };
            mo.pending.clear();
            deliver(cx, mo);
        }
    }
    if let Some(slots) = slots {
        crate::slots::fire(cx, slots);
    }
}

/// Доставка записей одного наблюдателя (транзитные регистрации снимаются).
fn deliver<'s>(cx: &mut Scope<'s, '_>, mo: Gc<'s, MutationObserver>) {
    drop_transients(cx, mo, None);
    let bag = mo.take_records_bag(cx);
    let Some(f) = mo.callback.get(cx).and_then(JsValue::as_function) else {
        return;
    };
    // Blink: записи и наблюдатель оборачиваются в контексте создания колбэка.
    let realm: JsObject<'s> = f.into();
    let mut items: Vec<JsValue<'s>> = Vec::new();
    let mut i = 0;
    while let Some(r) = bag.v.get(cx, i) {
        items.push(untra_js::to_js_in(cx, r, realm).into());
        i += 1;
    }
    if items.is_empty() {
        return;
    }
    let arr = JsObject::array(cx, &items);
    let this: JsValue<'s> = untra_js::to_js_in(cx, mo, realm).into();
    if let Err(c) = f.call_caught(cx, this, &[arr.into(), this]) {
        event_loop::report_caught(cx, c);
    }
}

/// Снимает с узла регистрации, для которых `drop` истинно; остались ли другие регистрации `mo`.
fn strip<'s>(
    cx: &mut Scope<'s, '_>,
    n: Gc<'s, Node>,
    mo: Gc<'s, MutationObserver>,
    drop: impl Fn(&mut Scope<'s, '_>, Gc<'s, Registration>) -> bool,
) -> bool {
    let Some(rare) = n.rare(cx) else { return false };
    let mut keep = false;
    let mut k = 0;
    while let Some(reg) = rare.observers.get(cx, k) {
        let mine = reg.observer.get(cx).is_some_and(|o| Gc::ptr_eq(o, mo));
        if mine && drop(cx, reg) {
            rare.observers.remove(cx, k);
        } else {
            keep |= mine && reg.transient;
            k += 1;
        }
    }
    keep
}

/// Снимает транзитные регистрации наблюдателя: все или порождённые `source` (Blink
/// `MutationObserverRegistration::ClearTransientRegistrations`). Цена — их число: узлы с
/// обычной регистрацией лежат в другом списке.
fn drop_transients<'s>(cx: &mut Scope<'s, '_>, mo: Gc<'s, MutationObserver>, source: Option<Gc<'s, Registration>>) {
    let old = mo.transients.get(cx).expect("транзитные узлы");
    if old.v.is_empty(cx) {
        return;
    }
    let new = SlotBag::empty(cx);
    let mut i = 0;
    while let Some(slot) = old.v.get(cx, i) {
        i += 1;
        let Some(n) = slot.n.get(cx) else { continue };
        let left = strip(cx, n, mo, |cx, reg| {
            reg.transient
                && source.is_none_or(|s| reg.source.get(cx).is_some_and(|x| Gc::ptr_eq(x, s)))
        });
        if left {
            new.v.push(cx, slot);
        }
    }
    count_slots(i);
    mo.transients.set(cx, Some(new));
}

/// DOM `disconnect`: снимает все регистрации наблюдателя.
fn drop_all<'s>(cx: &mut Scope<'s, '_>, mo: Gc<'s, MutationObserver>) {
    drop_transients(cx, mo, None);
    let old = mo.nodes.get(cx).expect("список узлов");
    let mut i = 0;
    while let Some(slot) = old.v.get(cx, i) {
        i += 1;
        if let Some(n) = slot.n.get(cx) {
            strip(cx, n, mo, |_, _| true);
        }
    }
    count_slots(i);
    let new = SlotBag::empty(cx);
    mo.nodes.set(cx, Some(new));
    mo.sweep_at.set(SWEEP_MIN);
}

/// Узел с обычной регистрацией — в список наблюдателя. Ячейки собранных узлов убираются, когда
/// список удвоился с прошлой уборки (у Blink это делает слабое множество `registrations_`):
/// на одну регистрацию — O(1) в среднем.
fn track<'s>(cx: &mut Scope<'s, '_>, mo: Gc<'s, MutationObserver>, slot: Gc<'s, NodeSlot>) {
    let mut bag = mo.nodes.get(cx).expect("список узлов");
    if bag.v.len(cx) >= mo.sweep_at.get() {
        let live = SlotBag::empty(cx);
        let mut i = 0;
        while let Some(s) = bag.v.get(cx, i) {
            i += 1;
            if s.n.get(cx).is_some() {
                live.v.push(cx, s);
            }
        }
        count_slots(i);
        mo.sweep_at.set((live.v.len(cx) * 2).max(SWEEP_MIN));
        mo.nodes.set(cx, Some(live));
        bag = live;
    }
    bag.v.push(cx, slot);
}

/// DOM «remove»: транзитные наблюдатели для удаляемого `node` (родитель `parent` ещё на месте).
/// Как Blink `ObservedSubtreeNodeWillDetach`, в отличие от стандарта: источник вложенной
/// транзитной — исходная регистрация, а наблюдатель встаёт на доставку и без записей.
pub(crate) fn transient_for_removal<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, node: Gc<'s, Node>) {
    if !observing() {
        return;
    }
    let mut anc = Some(parent);
    while let Some(a) = anc {
        if let Some(rare) = a.rare(cx) {
            let mut i = 0;
            while let Some(reg) = rare.observers.get(cx, i) {
                i += 1;
                if !reg.opts.subtree {
                    continue;
                }
                let Some(obs) = reg.observer.get(cx) else { continue };
                let source = reg.source.get(cx).unwrap_or(reg);
                add_registration(cx, node, obs, reg.opts.clone(), Some(source));
                schedule(cx, obs);
            }
        }
        anc = a.parent(cx);
    }
}

fn add_registration<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    obs: Gc<'s, MutationObserver>,
    opts: Options,
    source: Option<Gc<'s, Registration>>,
) {
    let rare = node.ensure_rare(cx);
    // Дубли (тот же наблюдатель и тот же источник) не добавляются.
    let mut i = 0;
    while let Some(r) = rare.observers.get(cx, i) {
        i += 1;
        if !r.observer.get(cx).is_some_and(|o| Gc::ptr_eq(o, obs)) || r.transient != source.is_some() {
            continue;
        }
        let same = match (source, r.source.get(cx)) {
            (Some(a), Some(b)) => Gc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
    }
    let transient = source.is_some();
    attach(cx, node, obs, opts, source);
    let slot = Gc::new(cx, NodeSlot { n: WeakMember::empty() });
    slot.n.set(cx, Some(node));
    if transient {
        obs.transients.get(cx).expect("транзитные узлы").v.push(cx, slot);
    } else {
        track(cx, obs, slot);
    }
}

/// Кладёт регистрацию в список узла.
fn attach<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    obs: Gc<'s, MutationObserver>,
    opts: Options,
    source: Option<Gc<'s, Registration>>,
) {
    let rare = node.ensure_rare(cx);
    let reg = Gc::new(
        cx,
        Registration {
            observer: Member::empty(),
            source: Member::empty(),
            opts,
            transient: source.is_some(),
        },
    );
    reg.observer.set(cx, Some(obs));
    reg.source.set(cx, source);
    rare.observers.push(cx, reg);
}

/// Запись об изменении атрибута `name` элемента `el` (`old` — прежнее значение).
pub(crate) fn attr_changed<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    name: &html5ever::QualName,
    old: Option<String>,
) {
    let new = el.with_attrs(cx, |a| a.iter().find(|x| crate::node::same_name(&x.name, name)).map(|x| x.value.clone()));
    let why = if new == old { crate::node::TreeBump::AttrSame } else { crate::node::TreeBump::Attr };
    crate::id_map::attr_changed(cx, el, name, old.as_deref());
    if &*name.local == "type" && name.ns == html5ever::ns!() {
        crate::forms::type_changed(cx, el, old.as_deref());
        crate::cssom_sheets::source_changed(cx, el);
    }
    let edit = crate::node::bump_dirty(cx, why, el, crate::node::StyleDirt::Attr(&name.local));
    if name.ns == html5ever::ns!() {
        if why == crate::node::TreeBump::Attr {
            crate::collections::form_names::attr_changed(cx, el, &name.local, old.as_deref());
            if matches!(&*name.local, "name" | "type" | "form") {
                crate::radio_group::forget(cx, el);
            } else if &*name.local == "checked" && old.is_some() != new.is_some() {
                crate::radio_group::checked_attr(cx, el, new.is_some());
            }
        } else {
            crate::collections::form_names::attr_rewritten(&name.local);
        }
    }
    crate::base_element::attr_changed(cx, el, &name.local);
    if name.ns == html5ever::ns!()
        && crate::cssom_sheets::owns_sheet(&el)
        && crate::sheets::is_source_attr(el.is_html_element("link"), &name.local)
    {
        if &*name.local == "type" && el.is_html_element("style") {
            // Blink `HTMLStyleElement::ParseAttribute`: и при прежнем значении.
            crate::sheets::style_changed(cx, el);
        } else {
            crate::sheets::source_attr_changed(cx, el);
        }
    }
    crate::rendering::attr_changed(cx, el, name, old.as_deref(), edit);
    crate::slots::attr_changed(cx, el, name, old.as_deref());
    crate::attr_elements::attr_changed(cx, el, name);
    if matches!(&*name.local, "tabindex" | "disabled" | "hidden" | "href" | "contenteditable" | "type" | "controls") {
        crate::focus::after_attr_change(cx, el);
    }
    if &*name.local == "nonce" && name.ns == html5ever::ns!()
        && let Some(r) = el.rare(cx) {
            r.nonce.set(cx, None);
        }
    // HTML «attribute change steps» `iframe` — после записи (Blink `ParseAttribute` после
    // `WillModifyAttribute`).
    if matches!(&*name.local, "width" | "height") && name.ns == html5ever::ns!() && el.is_html_element("canvas") {
        crate::canvas::size_changed(cx, el);
    }
    if &*name.local == "type" && name.ns == html5ever::ns!() {
        crate::file_list::type_changed(cx, el, old.as_deref());
    }
    let frame = matches!(&*name.local, "src" | "srcdoc") && name.ns == html5ever::ns!() && el.is_html_element("iframe");
    let frame_old = if frame { old.clone() } else { None };
    let sub = crate::subresources::watched(&el, name);
    let sub_old = if sub { old.clone() } else { None };
    crate::custom_elements::attr_changed(cx, el, name, old.as_deref());
    let popover_old = if &*name.local == "popover" { old.clone() } else { None };
    let dialog = crate::html_dialog::watches(el, name);
    let dialog_old = if dialog { old.clone() } else { None };
    if observing() {
        let ns: &str = &name.ns;
        queue(
            cx,
            Kind::Attributes(&name.local, (!ns.is_empty()).then_some(ns), old),
            el,
            Nodes::None,
            Nodes::None,
            None,
            None,
        );
    }
    if &*name.local == "sandbox" && name.ns == html5ever::ns!() {
        crate::frames::sandbox_attr_set(cx, el);
    }
    if frame {
        crate::frames::attr_changed(cx, el, &name.local, frame_old);
    }
    if sub {
        crate::subresources::attr_changed(cx, el, &name.local, sub_old.as_deref());
        crate::modulepreload::attr_changed(cx, el, &name.local, sub_old.as_deref());
    }
    crate::handlers::attr_changed(cx, el, name, None);
    crate::script::attr_changed(cx, el, name);
    crate::text_track::attr_changed(cx, el, name);
    crate::popover::attr_changed(cx, el, name, popover_old.as_deref());
    if dialog {
        crate::html_dialog::attr_changed(cx, el, &name.local, dialog_old.as_deref());
    }
}

/// Запись об изменении символьных данных узла (`old` — прежние данные).
pub(crate) fn data_changed<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, old: String) {
    if observing() {
        queue(cx, Kind::CharacterData(old), node, Nodes::None, Nodes::None, None, None);
    }
    crate::sheets::text_changed(cx, node);
}

/// Пуст ли список узлов записи.
pub(crate) fn nodes_empty<'s>(cx: &mut Scope<'s, '_>, n: Nodes<'s>) -> bool {
    match n {
        Nodes::None => true,
        Nodes::One(_) => false,
        Nodes::Bag(b) => b.v.is_empty(cx),
    }
}

fn type_error(msg: &str) -> Error {
    Error::Type(msg.into())
}

impl MutationObserverMethods<Dom> for MutationObserver {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, callback: JsFunction<'s>) -> Fallible<Gc<'s, Self>> {
        OBSERVED.with(|o| o.set(true));
        let m = Gc::new(
            cx,
            MutationObserver {
                wrapper: WrapperSlot::new(),
                callback: TracedRef::empty(),
                records: Member::empty(),
                nodes: Member::empty(),
                transients: Member::empty(),
                sweep_at: Cell::new(SWEEP_MIN),
                pending: Waiting::default(),
                id: NEXT_ID.with(|c| {
                    c.set(c.get() + 1);
                    c.get()
                }),
            },
        );
        m.callback.set(cx, Some(callback.into()));
        let (r, n, t) = (Gc::new(cx, RecBag { v: MemberVec::new() }), SlotBag::empty(cx), SlotBag::empty(cx));
        m.records.set(cx, Some(r));
        m.nodes.set(cx, Some(n));
        m.transients.set(cx, Some(t));
        Ok(m)
    }

    fn observe<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        target: Gc<'s, Node>,
        options: MutationObserverInit,
    ) -> Fallible<()> {
        let mut o = Options {
            child_list: options.child_list,
            attributes: options.attributes.unwrap_or(false),
            character_data: options.character_data.unwrap_or(false),
            subtree: options.subtree,
            attribute_old: options.attribute_old_value.unwrap_or(false),
            character_old: options.character_data_old_value.unwrap_or(false),
            filter: options.attribute_filter,
        };
        if (options.attribute_old_value.is_some() || o.filter.is_some()) && options.attributes.is_none() {
            o.attributes = true;
        }
        if options.character_data_old_value.is_some() && options.character_data.is_none() {
            o.character_data = true;
        }
        if o.attribute_old && !o.attributes {
            return Err(type_error(
                "The options object may only set 'attributeOldValue' to true when 'attributes' is true or not present.",
            ));
        }
        if o.filter.is_some() && !o.attributes {
            return Err(type_error(
                "The options object may only set 'attributeFilter' when 'attributes' is true or not present.",
            ));
        }
        if o.character_old && !o.character_data {
            return Err(type_error(
                "The options object may only set 'characterDataOldValue' to true when 'characterData' is true or not present.",
            ));
        }
        if !o.child_list && !o.attributes && !o.character_data {
            return Err(type_error(
                "The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.",
            ));
        }
        let rare = target.ensure_rare(cx);
        let mut i = 0;
        while let Some(reg) = rare.observers.get(cx, i) {
            i += 1;
            if reg.transient || !reg.observer.get(cx).is_some_and(|x| Gc::ptr_eq(x, this)) {
                continue;
            }
            // Транзитные, порождённые этой регистрацией, снимаются; параметры заменяются.
            // Узел в списке наблюдателя уже есть.
            drop_transients(cx, this, Some(reg));
            rare.observers.remove(cx, i - 1);
            attach(cx, target, this, o, None);
            return Ok(());
        }
        add_registration(cx, target, this, o, None);
        Ok(())
    }

    fn disconnect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        drop_all(cx, this);
        let _ = this.take_records_bag(cx);
    }

    fn take_records<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        let bag = this.take_records_bag(cx);
        let mut out = Vec::new();
        let mut i = 0;
        while let Some(r) = bag.v.get(cx, i) {
            out.push(AnyGc::from(r));
            i += 1;
        }
        out
    }
}

impl MutationRecordMethods<Dom> for MutationRecord {
    fn type_<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.d.kind.to_string()
    }
    fn target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        this.target.get(cx).expect("цель записи")
    }
    fn added_nodes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NodeList> {
        this.added.get(cx).expect("addedNodes")
    }
    fn removed_nodes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NodeList> {
        this.removed.get(cx).expect("removedNodes")
    }
    fn previous_sibling<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.prev.get(cx)
    }
    fn next_sibling<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.next.get(cx)
    }
    fn attribute_name<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<String> {
        this.d.name.clone()
    }
    fn attribute_namespace<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<String> {
        this.d.ns.clone()
    }
    fn old_value<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<String> {
        this.d.old.clone()
    }
}

