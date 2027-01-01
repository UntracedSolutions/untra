//! Путь события через теневые деревья (Blink `EventPath`, `TreeScopeEventContext`): у каждой
//! области деревьев пути — своя цель и `relatedTarget`; граница закрытых корней — для `composedPath()`.
#![forbid(unsafe_code)]

use crate::node::{Node, root_of};
use crate::shadow;
use untra_js::{Gc, Member, MemberVec, Scope, Trace};

/// Область дерева: теневой корень или документ.
#[derive(Trace)]
pub(crate) struct TreeCtx {
    root: Member<Node>,
    /// Область хозяина.
    parent: Member<TreeCtx>,
    /// Цель события, видимая в этой области.
    pub(crate) target: Member<Node>,
    /// `relatedTarget`, видимый в этой области.
    pub(crate) related: Member<Node>,
    #[no_trace]
    pub(crate) shadow: bool,
    #[no_trace]
    closed: bool,
}

/// Области узлов пути; строится до рассылки, изменения дерева за её время не видны.
#[derive(Trace)]
pub(crate) struct PathScopes {
    /// Область узла пути с тем же номером.
    of: MemberVec<TreeCtx>,
    trees: MemberVec<TreeCtx>,
}

/// Blink `Node::GetTreeScope`: теневой корень узла, иначе его документ.
fn tree_scope<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Gc<'s, Node> {
    let root = root_of(cx, n);
    if root.is_shadow_root() { root } else { Node::owner_document(root, cx).unwrap_or(root) }
}

/// Blink `Node::IsInShadowTree`.
pub(crate) fn in_shadow_tree<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    root_of(cx, n).is_shadow_root()
}

/// DOM «get the parent» узла внутри деревьев (Blink `CalculatePath`): назначенный слот, у корня —
/// хозяин (`stop` — корень цели несоставного события, дальше пути нет), иначе родитель.
pub(crate) fn parent<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, stop: Option<Gc<'s, Node>>) -> Option<Gc<'s, Node>> {
    if let Some(slot) = crate::slots::assigned_slot(cx, n) {
        return Some(slot);
    }
    if n.is_shadow_root() {
        return if stop.is_some_and(|s| Gc::ptr_eq(s, n)) { None } else { shadow::host_of(cx, n) };
    }
    n.parent(cx)
}

/// Теневой корень цели несоставного события.
pub(crate) fn stop_at<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, composed: bool) -> Option<Gc<'s, Node>> {
    if composed {
        return None;
    }
    Some(root_of(cx, target)).filter(|r| r.is_shadow_root())
}

/// Blink `IsInclusiveAncestorOf`.
fn inclusive_ancestor<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, TreeCtx>, t: Gc<'s, TreeCtx>) -> bool {
    let mut cur = Some(t);
    while let Some(x) = cur {
        if Gc::ptr_eq(x, a) {
            return true;
        }
        cur = x.parent.get(cx);
    }
    false
}

/// Blink `TreeScopeEventContext::IsUnclosedTreeOf`: узлы области `t` видны из области `other`.
fn unclosed<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TreeCtx>, other: Gc<'s, TreeCtx>) -> bool {
    if inclusive_ancestor(cx, t, other) {
        return true;
    }
    let mut closed = Some(t);
    while let Some(c) = closed.filter(|c| !c.closed) {
        closed = c.parent.get(cx);
    }
    let Some(closed) = closed else { return true };
    inclusive_ancestor(cx, other, t) && (Gc::ptr_eq(closed, other) || !inclusive_ancestor(cx, other, closed))
}

impl PathScopes {
    fn empty<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, PathScopes> {
        Gc::new(cx, PathScopes { of: MemberVec::new(), trees: MemberVec::new() })
    }

    pub(crate) fn at<'s>(&self, cx: &Scope<'s, '_>, i: usize) -> Option<Gc<'s, TreeCtx>> {
        self.of.get(cx, i)
    }

    fn find<'s>(&self, cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> Option<Gc<'s, TreeCtx>> {
        (0..self.trees.len(cx))
            .filter_map(|i| self.trees.get(cx, i))
            .find(|t| t.root.get(cx).is_some_and(|r| Gc::ptr_eq(r, root)))
    }

    /// Blink `EnsureTreeScopeEventContext`: область и недостающие области её хозяев (без рекурсии).
    fn ensure<'s>(&self, cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, current: Gc<'s, Node>) -> Gc<'s, TreeCtx> {
        let from = self.trees.len(cx);
        let mut inner: Option<Gc<'s, TreeCtx>> = None;
        let mut first = None;
        let mut at = Some(root);
        while let Some(r) = at {
            let known = self.find(cx, r);
            let t = match known {
                Some(t) => t,
                None => {
                    let ctx = TreeCtx {
                        root: Member::empty(),
                        parent: Member::empty(),
                        target: Member::empty(),
                        related: Member::empty(),
                        shadow: r.is_shadow_root(),
                        closed: r.is_closed_root(),
                    };
                    let t = Gc::new(cx, ctx);
                    t.root.set(cx, Some(r));
                    self.trees.push(cx, t);
                    t
                }
            };
            if let Some(i) = inner {
                i.parent.set(cx, Some(t));
            }
            first = first.or(Some(t));
            inner = Some(t);
            at = match known {
                Some(_) => None,
                None => shadow::host_of(cx, r).map(|h| tree_scope(cx, h)),
            };
        }
        // Цель области хозяина, если известна, — и цель вложенных (снаружи внутрь).
        for i in (from..self.trees.len(cx)).rev() {
            let Some(t) = self.trees.get(cx, i) else { continue };
            let outer = t.parent.get(cx).and_then(|p| p.target.get(cx));
            t.target.set(cx, outer);
        }
        let t = first.expect("область корня есть всегда");
        if t.target.get(cx).is_none() {
            t.target.set(cx, Some(current));
        }
        t
    }

    /// Blink `CalculateAdjustedTargets` для следующего узла пути; `prev` — предыдущий.
    fn add<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, prev: Option<Gc<'s, Node>>) {
        let last = self.of.len(cx).checked_sub(1).and_then(|i| self.of.get(cx, i));
        // Родитель — в той же области.
        let same = match prev {
            Some(p) => p.parent(cx).is_some_and(|x| Gc::ptr_eq(x, n)),
            None => false,
        };
        let t = match last.filter(|_| same) {
            Some(t) => t,
            None => {
                let root = tree_scope(cx, n);
                self.ensure(cx, root, n)
            }
        };
        self.of.push(cx, t);
    }

    pub(crate) fn of_path<'s>(cx: &mut Scope<'s, '_>, nodes: &MemberVec<Node>) -> Gc<'s, PathScopes> {
        let s = Self::empty(cx);
        let mut prev = None;
        for i in 0..nodes.len(cx) {
            let Some(n) = nodes.get(cx, i) else { continue };
            s.add(cx, n, prev);
            prev = Some(n);
        }
        s
    }

    /// Blink `AdjustForRelatedTarget`: `relatedTarget` каждой области; возврат — сколько узлов
    /// пути остаётся (`ShrinkForRelatedTarget`).
    pub(crate) fn retarget_related<'s>(&self, cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, related: Gc<'s, Node>) -> usize {
        let map = Self::empty(cx);
        let mut cur = Some(related);
        let mut prev = None;
        while let Some(n) = cur {
            map.add(cx, n, prev);
            prev = Some(n);
            cur = parent(cx, n, None);
        }
        for i in 0..self.trees.len(cx) {
            let Some(t) = self.trees.get(cx, i) else { continue };
            let mut at = Some(t);
            while let Some(x) = at {
                let found = match x.root.get(cx) {
                    Some(r) => map.find(cx, r).and_then(|m| m.target.get(cx)),
                    None => None,
                };
                if found.is_some() {
                    t.related.set(cx, found);
                    break;
                }
                at = x.parent.get(cx);
            }
        }
        let len = self.of.len(cx);
        let (own, other) = (tree_scope(cx, target), tree_scope(cx, related));
        let mut last: Option<Gc<'s, TreeCtx>> = None;
        for i in 0..len {
            let Some(t) = self.of.get(cx, i) else { continue };
            if last.is_some_and(|l| Gc::ptr_eq(l, t)) {
                continue;
            }
            last = Some(t);
            let (Some(a), Some(b)) = (t.target.get(cx), t.related.get(cx)) else { continue };
            if !Gc::ptr_eq(a, b) {
                continue;
            }
            let scope = tree_scope(cx, a);
            if !(Gc::ptr_eq(scope, own) && Gc::ptr_eq(scope, other)) {
                return i;
            }
        }
        len
    }

    /// Узел пути `i` виден в `composedPath()` из узла пути `from`.
    pub(crate) fn visible<'s>(&self, cx: &mut Scope<'s, '_>, i: usize, from: usize) -> bool {
        match (self.of.get(cx, i), self.of.get(cx, from)) {
            (Some(a), Some(b)) => unclosed(cx, a, b),
            _ => false,
        }
    }
}
