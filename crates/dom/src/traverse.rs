//! `TreeWalker` и `NodeIterator` (DOM §6): обход поддерева с фильтром
//! (`NodeFilter`: функция или объект с `acceptNode`). Итераторы документа
//! зарегистрированы в его редких данных слабыми ячейками [`IterSlot`]:
//! при удалении узла (`pre_remove`) их опорный узел корректируется (DOM
//! «NodeIterator pre-removing steps»); собранный итератор уходит из списка.

use crate::Dom;
use crate::node::{Node, doc_of, dom_err, next_in_tree};
use untra_bindings::{NodeIteratorMethods, TreeWalkerMethods};
use untra_js::{
    Error, Fallible, Gc, GcCell, JsObject, JsValue, Member, Scope, TracedRef, Trace, WeakMember,
    Wrappable, WrapperSlot,
};

const ACCEPT: u16 = 1;
const REJECT: u16 = 2;
const SKIP: u16 = 3;

/// Фильтр и маска: общая часть `TreeWalker` и `NodeIterator`.
#[derive(Trace)]
struct Filter {
    #[no_trace]
    what: u32,
    filter: TracedRef,
    /// DOM «active flag» (повторный вход фильтра — `InvalidStateError`).
    active: GcCell<bool>,
    /// Интерфейс и метод, из которого идёт обход (для текстов ошибок преобразования).
    #[no_trace]
    ctx: GcCell<(&'static str, &'static str)>,
}

impl Filter {
    fn new(what: u32) -> Filter {
        Filter { what, filter: TracedRef::empty(), active: GcCell::new(false), ctx: GcCell::new(("", "")) }
    }

    fn set_ctx(&self, cx: &mut Scope<'_, '_>, iface: &'static str, method: &'static str) {
        self.ctx.set(cx, (iface, method));
    }

    /// DOM «filter».
    fn run<'s>(&self, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Fallible<u16> {
        if self.active.get(cx) {
            return Err(dom_err("InvalidStateError", "Filter function can't be recursive"));
        }
        let bit = 1u32 << (crate::node::node_type(&node) - 1);
        if self.what & bit == 0 {
            return Ok(SKIP);
        }
        let Some(f) = self.filter.get(cx).and_then(JsValue::as_object) else {
            return Ok(ACCEPT);
        };
        self.active.set(cx, true);
        let ctx = self.ctx.get(cx);
        let r = call_filter(cx, f, node, ctx);
        self.active.set(cx, false);
        r
    }
}

fn call_filter<'s>(
    cx: &mut Scope<'s, '_>,
    f: JsObject<'s>,
    node: Gc<'s, Node>,
    ctx: (&'static str, &'static str),
) -> Fallible<u16> {
    let arg: JsValue<'s> = untra_js::to_js_in(cx, node, f).into();
    let not_callable = || {
        Error::Type(
            "Failed to execute 'acceptNode' on 'NodeFilter': The provided callback is not callable."
                .into(),
        )
    };
    let result = match f.as_function() {
        Some(func) => {
            let this = JsValue::undefined(cx);
            func.call(cx, this, &[arg])
        }
        None => {
            let m = match f.get(cx, "acceptNode") {
                Ok(m) => m,
                Err(v) => return Err(Error::value(cx, v)),
            };
            let Some(func) = m.as_function() else {
                return Err(not_callable());
            };
            func.call(cx, f.into(), &[arg])
        }
    };
    match result {
        Ok(v) => to_u16(cx, v, ctx),
        Err(v) => Err(Error::value(cx, v)),
    }
}

/// WebIDL `unsigned short` из результата колбэка: ToNumber (исключение — как у Chrome,
/// с префиксами `acceptNode` и метода), затем по модулю 2^16.
fn to_u16<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>, ctx: (&'static str, &'static str)) -> Fallible<u16> {
    let n = match v.to_number(cx) {
        Ok(n) => n,
        Err(e) => return Err(conversion_error(cx, e, ctx)),
    };
    if !n.is_finite() {
        return Ok(0);
    }
    Ok(n.trunc().rem_euclid(65536.0) as u16)
}

/// Исключение преобразования: Chrome дописывает в `message` префикс колбэка
/// (`TypeError` самого преобразования — ещё и префикс вызывающего метода).
fn conversion_error<'s>(cx: &mut Scope<'s, '_>, e: JsValue<'s>, ctx: (&'static str, &'static str)) -> Error {
    if let Some(o) = e.as_object() {
        let name = o.get(cx, "name").ok().map(|v| v.to_string_lossy(cx));
        let msg = o.get(cx, "message").ok().map(|v| v.to_string_lossy(cx));
        if let (Some(name), Some(msg)) = (name, msg) {
            let prefix = "Failed to execute 'acceptNode' on 'NodeFilter': ";
            let new = if name == "TypeError" {
                format!("{prefix}Failed to execute '{}' on '{}': {msg}", ctx.1, ctx.0)
            } else {
                format!("{prefix}{msg}")
            };
            let m = JsValue::string(cx, &new);
            let _ = o.create_data_property(cx, "message", m);
        }
    }
    Error::value(cx, e)
}

// --- TreeWalker ---

#[derive(Trace)]
pub struct TreeWalker {
    wrapper: WrapperSlot,
    root: Member<Node>,
    current: Member<Node>,
    f: Filter,
}

impl Wrappable for TreeWalker {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TreeWalker"
    }
}

impl TreeWalker {
    pub(crate) fn create<'s>(
        cx: &mut Scope<'s, '_>,
        root: Gc<'s, Node>,
        what: u32,
        filter: Option<JsObject<'s>>,
    ) -> Gc<'s, TreeWalker> {
        let w = Gc::new(
            cx,
            TreeWalker {
                wrapper: WrapperSlot::new(),
                root: Member::empty(),
                current: Member::empty(),
                f: Filter::new(what),
            },
        );
        w.root.set(cx, Some(root));
        w.current.set(cx, Some(root));
        w.f.filter.set(cx, filter.map(JsValue::from));
        w
    }

    fn root<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        self.root.get(cx).expect("у TreeWalker есть корень")
    }

    fn current<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        self.current.get(cx).expect("у TreeWalker есть текущий узел")
    }

    fn accept<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Fallible<bool> {
        Ok(self.f.run(cx, n)? == ACCEPT)
    }

    fn set_current<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
        self.current.set(cx, Some(n));
        Some(n)
    }

    /// DOM «traverse children».
    fn children<'s>(&self, cx: &mut Scope<'s, '_>, first: bool) -> Fallible<Option<Gc<'s, Node>>> {
        self.f.set_ctx(cx, "TreeWalker", if first { "firstChild" } else { "lastChild" });
        let (root, cur) = (self.root(cx), self.current(cx));
        let pick = |cx: &mut Scope<'s, '_>, n: Gc<'s, Node>| {
            if first { n.first_child(cx) } else { n.last_child(cx) }
        };
        let side = |cx: &mut Scope<'s, '_>, n: Gc<'s, Node>| {
            if first { n.next_sibling(cx) } else { n.prev_sibling(cx) }
        };
        let mut node = pick(cx, cur);
        while let Some(n) = node {
            let result = self.f.run(cx, n)?;
            if result == ACCEPT {
                return Ok(self.set_current(cx, n));
            }
            if result == SKIP
                && let Some(c) = pick(cx, n) {
                    node = Some(c);
                    continue;
                }
            let mut m = n;
            loop {
                if let Some(s) = side(cx, m) {
                    node = Some(s);
                    break;
                }
                match m.parent(cx) {
                    Some(p) if !Gc::ptr_eq(p, root) && !Gc::ptr_eq(p, cur) => m = p,
                    _ => return Ok(None),
                }
            }
        }
        Ok(None)
    }

    /// DOM «traverse siblings».
    fn siblings<'s>(&self, cx: &mut Scope<'s, '_>, next: bool) -> Fallible<Option<Gc<'s, Node>>> {
        self.f.set_ctx(cx, "TreeWalker", if next { "nextSibling" } else { "previousSibling" });
        let root = self.root(cx);
        let mut node = self.current(cx);
        if Gc::ptr_eq(node, root) {
            return Ok(None);
        }
        let side = |cx: &mut Scope<'s, '_>, n: Gc<'s, Node>| {
            if next { n.next_sibling(cx) } else { n.prev_sibling(cx) }
        };
        let down = |cx: &mut Scope<'s, '_>, n: Gc<'s, Node>| {
            if next { n.first_child(cx) } else { n.last_child(cx) }
        };
        loop {
            let mut sibling = side(cx, node);
            while let Some(s) = sibling {
                node = s;
                let result = self.f.run(cx, node)?;
                if result == ACCEPT {
                    return Ok(self.set_current(cx, node));
                }
                sibling = down(cx, node);
                if result == REJECT || sibling.is_none() {
                    sibling = side(cx, node);
                }
            }
            match node.parent(cx) {
                Some(p) if !Gc::ptr_eq(p, root) => node = p,
                _ => return Ok(None),
            }
            if self.accept(cx, node)? {
                return Ok(None);
            }
        }
    }
}

impl TreeWalkerMethods<Dom> for TreeWalker {
    fn root<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        TreeWalker::root(&this, cx)
    }

    fn what_to_show<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        this.f.what
    }

    fn filter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<JsObject<'s>> {
        this.f.filter.get(cx).and_then(JsValue::as_object)
    }

    fn current_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        this.current(cx)
    }

    fn set_current_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, Node>) {
        this.current.set(cx, Some(value));
    }

    fn parent_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        this.f.set_ctx(cx, "TreeWalker", "parentNode");
        let root = this.root(cx);
        let mut node = this.current(cx);
        while !Gc::ptr_eq(node, root) {
            let Some(p) = node.parent(cx) else { break };
            node = p;
            if this.accept(cx, node)? {
                return Ok(this.set_current(cx, node));
            }
        }
        Ok(None)
    }

    fn first_child<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        this.children(cx, true)
    }

    fn last_child<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        this.children(cx, false)
    }

    fn previous_sibling<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        this.siblings(cx, false)
    }

    fn next_sibling<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        this.siblings(cx, true)
    }

    fn previous_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        this.f.set_ctx(cx, "TreeWalker", "previousNode");
        let root = this.root(cx);
        let mut node = this.current(cx);
        while !Gc::ptr_eq(node, root) {
            let mut sibling = node.prev_sibling(cx);
            while let Some(s) = sibling {
                node = s;
                let mut result = this.f.run(cx, node)?;
                while result != REJECT {
                    let Some(c) = node.last_child(cx) else { break };
                    node = c;
                    result = this.f.run(cx, node)?;
                }
                if result == ACCEPT {
                    return Ok(this.set_current(cx, node));
                }
                sibling = node.prev_sibling(cx);
            }
            let Some(p) = node.parent(cx) else { return Ok(None) };
            if Gc::ptr_eq(node, root) {
                return Ok(None);
            }
            node = p;
            if this.accept(cx, node)? {
                return Ok(this.set_current(cx, node));
            }
        }
        Ok(None)
    }

    fn next_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        this.f.set_ctx(cx, "TreeWalker", "nextNode");
        let root = this.root(cx);
        let mut node = this.current(cx);
        let mut result = ACCEPT;
        loop {
            while result != REJECT {
                let Some(c) = node.first_child(cx) else { break };
                node = c;
                result = this.f.run(cx, node)?;
                if result == ACCEPT {
                    return Ok(this.set_current(cx, node));
                }
            }
            let mut temp = Some(node);
            let mut found = None;
            while let Some(t) = temp {
                if Gc::ptr_eq(t, root) {
                    return Ok(None);
                }
                if let Some(s) = t.next_sibling(cx) {
                    found = Some(s);
                    break;
                }
                temp = t.parent(cx);
            }
            let Some(s) = found else { return Ok(None) };
            node = s;
            result = this.f.run(cx, node)?;
            if result == ACCEPT {
                return Ok(this.set_current(cx, node));
            }
        }
    }
}

// --- NodeIterator ---

#[derive(Trace)]
pub struct NodeIterator {
    wrapper: WrapperSlot,
    root: Member<Node>,
    reference: Member<Node>,
    before: GcCell<bool>,
    f: Filter,
}

impl Wrappable for NodeIterator {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "NodeIterator"
    }
}

/// Слабая ячейка итератора в списке документа.
#[derive(Trace)]
pub struct IterSlot {
    it: WeakMember<NodeIterator>,
}

impl NodeIterator {
    pub(crate) fn create<'s>(
        cx: &mut Scope<'s, '_>,
        root: Gc<'s, Node>,
        what: u32,
        filter: Option<JsObject<'s>>,
    ) -> Gc<'s, NodeIterator> {
        let it = Gc::new(
            cx,
            NodeIterator {
                wrapper: WrapperSlot::new(),
                root: Member::empty(),
                reference: Member::empty(),
                before: GcCell::new(true),
                f: Filter::new(what),
            },
        );
        it.root.set(cx, Some(root));
        it.reference.set(cx, Some(root));
        it.f.filter.set(cx, filter.map(JsValue::from));
        if let Some(doc) = doc_of(cx, root) {
            let rare = doc.ensure_rare(cx);
            // Собранные итераторы уходят из списка.
            let mut i = 0;
            while let Some(s) = rare.iterators.get(cx, i) {
                if s.it.get(cx).is_none() {
                    rare.iterators.remove(cx, i);
                } else {
                    i += 1;
                }
            }
            let slot = Gc::new(cx, IterSlot { it: WeakMember::empty() });
            slot.it.set(cx, Some(it));
            rare.iterators.push(cx, slot);
        }
        it
    }

    /// DOM «traverse».
    fn traverse<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, next: bool) -> Fallible<Option<Gc<'s, Node>>> {
        this.f.set_ctx(cx, "NodeIterator", if next { "nextNode" } else { "previousNode" });
        let root = this.root.get(cx).expect("корень");
        let mut node = this.reference.get(cx).expect("опорный узел");
        let mut before = this.before.get(cx);
        loop {
            if next {
                if before {
                    before = false;
                } else {
                    match next_in_tree(cx, node, root) {
                        Some(n) => node = n,
                        None => return Ok(None),
                    }
                }
            } else if before {
                match preceding(cx, node, root) {
                    Some(n) => node = n,
                    None => return Ok(None),
                }
            } else {
                before = true;
            }
            if this.f.run(cx, node)? == ACCEPT {
                break;
            }
        }
        this.reference.set(cx, Some(node));
        this.before.set(cx, before);
        Ok(Some(node))
    }

    /// DOM «NodeIterator pre-removing steps».
    fn pre_remove<'s>(&self, cx: &mut Scope<'s, '_>, removed: Gc<'s, Node>) {
        let (Some(root), Some(reference)) = (self.root.get(cx), self.reference.get(cx)) else {
            return;
        };
        // Blink `UpdateForNodeRemoval`: действует только удаление потомка корня.
        if crate::node::is_inclusive_ancestor(cx, removed, root)
            || !crate::node::is_inclusive_ancestor(cx, removed, reference)
        {
            return;
        }
        if self.before.get(cx) {
            // Первый следующий узел вне поддерева `removed` в пределах корня.
            let mut cur = removed;
            while !Gc::ptr_eq(cur, root) {
                if let Some(s) = cur.next_sibling(cx) {
                    self.reference.set(cx, Some(s));
                    return;
                }
                match cur.parent(cx) {
                    Some(p) => cur = p,
                    None => break,
                }
            }
            self.before.set(cx, false);
        }
        match removed.prev_sibling(cx) {
            None => {
                let p = removed.parent(cx);
                self.reference.set(cx, p);
            }
            Some(mut n) => {
                while let Some(c) = n.last_child(cx) {
                    n = c;
                }
                self.reference.set(cx, Some(n));
            }
        }
    }
}

/// Предыдущий узел в порядке дерева внутри `root`.
fn preceding<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if Gc::ptr_eq(n, root) {
        return None;
    }
    match n.prev_sibling(cx) {
        Some(mut p) => {
            while let Some(c) = p.last_child(cx) {
                p = c;
            }
            Some(p)
        }
        None => n.parent(cx),
    }
}

impl NodeIteratorMethods<Dom> for NodeIterator {
    fn root<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        this.root.get(cx).expect("корень")
    }

    fn reference_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        this.reference.get(cx).expect("опорный узел")
    }

    fn pointer_before_reference_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.before.get(cx)
    }

    fn what_to_show<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        this.f.what
    }

    fn filter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<JsObject<'s>> {
        this.f.filter.get(cx).and_then(JsValue::as_object)
    }

    fn next_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        Self::traverse(this, cx, true)
    }

    fn previous_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        Self::traverse(this, cx, false)
    }

    /// DOM: «detach() — ничего не делает».
    fn detach<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) {}
}

/// Шаги «removing steps» для итераторов документа узла (вызывает `node::detach`).
pub(crate) fn pre_remove<'s>(cx: &mut Scope<'s, '_>, removed: Gc<'s, Node>, doc: Gc<'s, Node>) {
    let Some(rare) = doc.rare(cx) else { return };
    let mut i = 0;
    while let Some(s) = rare.iterators.get(cx, i) {
        if let Some(it) = s.it.get(cx) {
            it.pre_remove(cx, removed);
        }
        i += 1;
    }
}
