//! `Range` и `StaticRange` (DOM §5). Один тип реализации на
//! `AbstractRange`, `Range` и `StaticRange` (вид — `stat`). Живые диапазоны
//! зарегистрированы в редких данных документа слабыми ячейками [`RangeSlot`];
//! шаги «insert», «remove», «replace data», «split a Text node» и «normalize»
//! правят их границы (`on_insert`, `on_remove`, `char_replace`, `on_split`,
//! `on_merge`; вызывает `node::insert`/`node::detach` и операции над текстом).

use crate::Dom;
use crate::node::{
    self, Node, NodeKind, dom_err, doc_of, hierarchy, is_inclusive_ancestor, next_in_tree,
    node_name, root_of,
};
use untra_bindings::{
    AbstractRangeMethods, NodeRangeMethods, RangeMethods, StaticRangeInit, StaticRangeMethods,
};
use untra_js::{
    Error, Fallible, Gc, GcCell, Member, MemberVec, Scope, Trace, WeakMember, Wrappable, WrapperSlot,
};

#[derive(Trace)]
pub struct Range {
    wrapper: WrapperSlot,
    start: Member<Node>,
    end: Member<Node>,
    so: GcCell<u32>,
    eo: GcCell<u32>,
    #[no_trace]
    stat: bool,
    /// Диапазон — диапазон выделения документа (Blink `DocumentCachedRange`): правки его
    /// границ методами `Range` переносятся в выделение ([`crate::selection::range_updated`]).
    #[no_trace]
    pub(crate) selected: GcCell<bool>,
    /// Внутренняя точка выделения (Blink `SelectionInDOMTree` anchor/focus): схлопнутый
    /// живой диапазон, наружу не выдаётся.
    #[no_trace]
    pub(crate) point: bool,
}

impl Wrappable for Range {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.stat { "StaticRange" } else { "Range" }
    }
}

/// Слабая ячейка живого диапазона в списке документа.
#[derive(Trace)]
pub struct RangeSlot {
    r: WeakMember<Range>,
}

/// Временный список узлов (`Gc` в `Vec` запрещён).
#[derive(Trace)]
struct NodeBag {
    v: MemberVec<Node>,
}

pub(crate) type Pt<'s> = (Gc<'s, Node>, u32);

/// Границы диапазона (снимок).
#[derive(Clone, Copy)]
struct B<'s> {
    sn: Gc<'s, Node>,
    so: u32,
    en: Gc<'s, Node>,
    eo: u32,
}

fn len32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn is_char(n: &Node) -> bool {
    n.is_char_data()
}

/// DOM «length» узла.
pub(crate) fn node_len<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> u32 {
    match n.kind {
        NodeKind::Doctype { .. } | NodeKind::Attr { .. } => 0,
        NodeKind::Text | NodeKind::CData | NodeKind::Comment | NodeKind::Pi { .. } => {
            len32(n.data(cx).encode_utf16().count())
        }
        _ => {
            let mut k = 0u32;
            let mut c = n.first_child(cx);
            while let Some(ch) = c {
                k = k.saturating_add(1);
                c = ch.next_sibling(cx);
            }
            k
        }
    }
}

pub(crate) fn index_of<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> u32 {
    let mut k = 0u32;
    let mut c = n.prev_sibling(cx);
    while let Some(p) = c {
        k += 1;
        c = p.prev_sibling(cx);
    }
    k
}

fn substring<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, from: u32, count: u32) -> String {
    let u: Vec<u16> = n.data(cx).encode_utf16().collect();
    let start = (from as usize).min(u.len());
    let end = start.saturating_add(count as usize).min(u.len());
    String::from_utf16_lossy(&u[start..end])
}

/// DOM «position of a boundary point»: -1 до, 0 равна, 1 после.
pub(crate) fn bp_cmp<'s>(cx: &mut Scope<'s, '_>, a: Pt<'s>, b: Pt<'s>) -> i8 {
    let ((na, oa), (nb, ob)) = (a, b);
    if Gc::ptr_eq(na, nb) {
        return match oa.cmp(&ob) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        };
    }
    if crate::tree::compare_position(cx, nb, na) & 4 != 0 {
        return -bp_cmp(cx, b, a);
    }
    if is_inclusive_ancestor(cx, na, nb) {
        let mut child = nb;
        while let Some(p) = child.parent(cx) {
            if Gc::ptr_eq(p, na) {
                break;
            }
            child = p;
        }
        if index_of(cx, child) < oa {
            return 1;
        }
    }
    -1
}

pub(crate) fn check_node(n: &Node) -> Fallible<()> {
    if let NodeKind::Doctype { name } = &n.kind {
        return Err(dom_err(
            "InvalidNodeTypeError",
            format!("The node provided is of type '{name}'."),
        ));
    }
    Ok(())
}

pub(crate) fn check_offset<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, offset: u32) -> Fallible<()> {
    let len = node_len(cx, n);
    if offset <= len {
        return Ok(());
    }
    Err(dom_err(
        "IndexSizeError",
        if is_char(&n) {
            format!("The offset {offset} is larger than the node's length ({len}).")
        } else if offset > i32::MAX as u32 {
            format!("The offset {offset} is invalid.")
        } else {
            format!("There is no child at offset {offset}.")
        },
    ))
}

impl Range {
    fn alloc<'s>(cx: &mut Scope<'s, '_>, stat: bool, point: bool) -> Gc<'s, Range> {
        Gc::new(
            cx,
            Range {
                wrapper: WrapperSlot::new(),
                start: Member::empty(),
                end: Member::empty(),
                so: GcCell::new(0),
                eo: GcCell::new(0),
                stat,
                selected: GcCell::new(false),
                point,
            },
        )
    }

    /// Живой диапазон `(node, offset)`–`(node, offset)`, зарегистрированный в документе узла.
    pub(crate) fn live<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, offset: u32) -> Gc<'s, Range> {
        Self::live_as(cx, node, offset, false)
    }

    /// Внутренняя точка выделения `(node, offset)` (см. поле `point`).
    pub(crate) fn point<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, offset: u32) -> Gc<'s, Range> {
        Self::live_as(cx, node, offset, true)
    }

    fn live_as<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, offset: u32, point: bool) -> Gc<'s, Range> {
        let r = Range::alloc(cx, false, point);
        r.start.set(cx, Some(node));
        r.end.set(cx, Some(node));
        r.so.set(cx, offset);
        r.eo.set(cx, offset);
        if let Some(doc) = doc_of(cx, node) {
            attach(cx, doc, r);
        }
        r
    }

    /// Границы `(начало, смещение, конец, смещение)`.
    pub(crate) fn bounds<'s>(&self, cx: &mut Scope<'s, '_>) -> (Gc<'s, Node>, u32, Gc<'s, Node>, u32) {
        let b = self.b(cx);
        (b.sn, b.so, b.en, b.eo)
    }

    /// Blink `Range::OwnerDocument`: документ границ (диапазон переходит в документ узла
    /// границы при `setStart`/`setEnd`).
    pub(crate) fn owner_document<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        let sn = self.b(cx).sn;
        doc_of(cx, sn)
    }

    /// Начало `(узел, смещение)`.
    pub(crate) fn start_pt<'s>(&self, cx: &mut Scope<'s, '_>) -> Pt<'s> {
        let b = self.b(cx);
        (b.sn, b.so)
    }

    /// Переносит схлопнутый диапазон в `(n, o)` без проверок (точки выделения).
    pub(crate) fn move_to<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, o: u32) {
        self.set_both(cx, n, o);
    }

    /// Снимает диапазон со списка живых диапазонов его документа.
    pub(crate) fn unregister<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if let Some(doc) = this.owner_document(cx) {
            detach(cx, doc, this);
        }
    }

    /// Blink `Range::IsConnected`.
    pub(crate) fn is_connected<'s>(&self, cx: &mut Scope<'s, '_>) -> bool {
        let sn = self.b(cx).sn;
        root_of(cx, sn).is_document()
    }

    fn b<'s>(&self, cx: &mut Scope<'s, '_>) -> B<'s> {
        B {
            sn: self.start.get(cx).expect("начало диапазона"),
            so: self.so.get(cx),
            en: self.end.get(cx).expect("конец диапазона"),
            eo: self.eo.get(cx),
        }
    }

    fn set_start_raw<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, o: u32) {
        self.start.set(cx, Some(n));
        self.so.set(cx, o);
    }

    fn set_end_raw<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, o: u32) {
        self.end.set(cx, Some(n));
        self.eo.set(cx, o);
    }

    fn set_both<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, o: u32) {
        self.set_start_raw(cx, n, o);
        self.set_end_raw(cx, n, o);
    }

    /// Схлопывание в `p`; `None` — в текущее начало (Blink: `end_ = start_`).
    fn collapse_to<'s>(&self, cx: &mut Scope<'s, '_>, p: Option<Pt<'s>>) {
        let (n, o) = p.unwrap_or_else(|| {
            let b = self.b(cx);
            (b.sn, b.so)
        });
        self.set_both(cx, n, o);
    }

    /// DOM «set the start or end». Узел другого документа переносит диапазон в список
    /// живых диапазонов этого документа (Blink `Range::SetDocument`).
    fn set_bound<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        n: Gc<'s, Node>,
        o: u32,
        is_start: bool,
    ) -> Fallible<()> {
        check_node(&n)?;
        check_offset(cx, n, o)?;
        let old_doc = Self::rehome(this, cx, n);
        let b = this.b(cx);
        if is_start {
            let differ = !Gc::ptr_eq(root_of(cx, n), root_of(cx, b.en));
            if differ || bp_cmp(cx, (n, o), (b.en, b.eo)) > 0 {
                this.set_end_raw(cx, n, o);
            }
            this.set_start_raw(cx, n, o);
        } else {
            let differ = !Gc::ptr_eq(root_of(cx, n), root_of(cx, b.sn));
            if differ || bp_cmp(cx, (n, o), (b.sn, b.so)) < 0 {
                this.set_start_raw(cx, n, o);
            }
            this.set_end_raw(cx, n, o);
        }
        crate::selection::range_updated(cx, this, old_doc, Some(is_start));
        Ok(())
    }

    /// Blink `Range::SetDocument`: узел `n` из другого документа — диапазон переходит в
    /// список живых диапазонов его документа. Возвращает прежний документ.
    fn rehome<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
        let old = this.owner_document(cx);
        if let (Some(o), Some(new)) = (old, doc_of(cx, n))
            && !Gc::ptr_eq(o, new)
        {
            detach(cx, o, this);
            attach(cx, new, this);
        }
        old
    }

    fn select<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Fallible<()> {
        let Some(p) = n.parent(cx) else {
            return Err(dom_err("InvalidNodeTypeError", "the given Node has no parent."));
        };
        let old_doc = Self::rehome(this, cx, p);
        let i = index_of(cx, n);
        this.set_start_raw(cx, p, i);
        this.set_end_raw(cx, p, i + 1);
        crate::selection::range_updated(cx, this, old_doc, None);
        Ok(())
    }
}

/// Вносит диапазон в список живых диапазонов документа (с чисткой собранных ячеек).
fn attach<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, r: Gc<'s, Range>) {
    let rare = doc.ensure_rare(cx);
    let mut i = 0;
    while let Some(s) = rare.ranges.get(cx, i) {
        if s.r.get(cx).is_none() {
            rare.ranges.remove(cx, i);
        } else {
            i += 1;
        }
    }
    let slot = Gc::new(cx, RangeSlot { r: WeakMember::empty() });
    slot.r.set(cx, Some(r));
    rare.ranges.push(cx, slot);
}

/// Убирает диапазон из списка живых диапазонов документа.
fn detach<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, r: Gc<'s, Range>) {
    let Some(rare) = doc.rare(cx) else { return };
    let mut i = 0;
    while let Some(s) = rare.ranges.get(cx, i) {
        if s.r.get(cx).is_some_and(|x| Gc::ptr_eq(x, r)) {
            rare.ranges.remove(cx, i);
            return;
        }
        i += 1;
    }
}

fn no_parent() -> untra_js::Error {
    dom_err("InvalidNodeTypeError", "the given Node has no parent.")
}

// --- хуки изменения дерева ---

/// Живые диапазоны документа (`None` — их нет).
fn live_ranges<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, f: &mut dyn FnMut(&mut Scope<'s, '_>, Gc<'s, Range>)) {
    let Some(rare) = doc.rare(cx) else { return };
    let mut i = 0;
    while let Some(s) = rare.ranges.get(cx, i) {
        if let Some(r) = s.r.get(cx) {
            f(cx, r);
        }
        i += 1;
    }
}

/// Документ с живыми диапазонами для узла (`None` — диапазонов нет). Ячейки собранных
/// диапазонов убираются: после сборки всех диапазонов хуки снова не вызываются.
pub(crate) fn registry<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let doc = if n.is_document() { Some(n) } else { Node::owner_document(n, cx) }?;
    let rare = doc.rare(cx)?;
    let mut i = 0;
    while let Some(s) = rare.ranges.get(cx, i) {
        if s.r.get(cx).is_none() {
            rare.ranges.remove(cx, i);
        } else {
            i += 1;
        }
    }
    (!rare.ranges.is_empty(cx)).then_some(doc)
}

/// DOM «insert»: после вставки `child` в `parent`.
pub(crate) fn on_insert<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    // Номер `child` нужен только диапазонам с границей в `parent`: считается при первой такой.
    let mut idx = None;
    live_ranges(cx, doc, &mut |cx, r| {
        // Точки выделения при вставке не сдвигаются: Blink 157 stable вызывает
        // `SelectionEditor::DidInsertNode` только с флагом `UpdateSelectionOnNodeInsertion`.
        if r.point {
            return;
        }
        let b = r.b(cx);
        if !Gc::ptr_eq(b.sn, parent) && !Gc::ptr_eq(b.en, parent) {
            return;
        }
        let index = *idx.get_or_insert_with(|| index_of(cx, child));
        if Gc::ptr_eq(b.sn, parent) && b.so > index {
            r.so.set(cx, b.so + 1);
        }
        if Gc::ptr_eq(b.en, parent) && b.eo > index {
            r.eo.set(cx, b.eo + 1);
        }
    });
}

/// DOM «remove»: перед отсоединением `node` (родитель ещё на месте).
pub(crate) fn on_remove<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, node: Gc<'s, Node>, parent: Gc<'s, Node>) {
    // Номер `node` считается только для диапазона, которого удаление касается.
    let mut idx = None;
    live_ranges(cx, doc, &mut |cx, r| {
        let b = r.b(cx);
        let touches = Gc::ptr_eq(b.sn, parent)
            || Gc::ptr_eq(b.en, parent)
            || is_inclusive_ancestor(cx, node, b.sn)
            || is_inclusive_ancestor(cx, node, b.en);
        if !touches {
            return;
        }
        let index = *idx.get_or_insert_with(|| index_of(cx, node));
        if is_inclusive_ancestor(cx, node, b.sn) {
            r.set_start_raw(cx, parent, index);
        }
        if is_inclusive_ancestor(cx, node, b.en) {
            r.set_end_raw(cx, parent, index);
        }
        let b = r.b(cx);
        if Gc::ptr_eq(b.sn, parent) && b.so > index {
            r.so.set(cx, b.so - 1);
        }
        if Gc::ptr_eq(b.en, parent) && b.eo > index {
            r.eo.set(cx, b.eo - 1);
        }
    });
}

/// DOM «replace data»: правка символьных данных с поправкой границ.
pub(crate) fn char_replace<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    offset: u32,
    count: u32,
    data: &str,
) {
    char_replace_with(cx, node, offset, count, data, true);
}

/// [`char_replace`]; `record` — ставить ли запись `characterData`.
pub(crate) fn char_replace_with<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    offset: u32,
    count: u32,
    data: &str,
    record: bool,
) {
    let cur: Vec<u16> = node.data(cx).encode_utf16().collect();
    let len = cur.len();
    let start = (offset as usize).min(len);
    let end = start.saturating_add(count as usize).min(len);
    let added: Vec<u16> = data.encode_utf16().collect();
    let count = len32(end - start);
    let new_len = len32(added.len());
    let mut out = cur[..start].to_vec();
    out.extend_from_slice(&added);
    out.extend_from_slice(&cur[end..]);
    let old_data = String::from_utf16_lossy(&cur);
    node.set_data(cx, String::from_utf16_lossy(&out));
    crate::pi::data_changed(cx, node);
    if record {
        crate::mutation::data_changed(cx, node, old_data);
    }
    if let Some(doc) = registry(cx, node) {
        let offset = len32(start);
        let mut moved = false;
        live_ranges(cx, doc, &mut |cx, r| {
            let b = r.b(cx);
            let adj = |o: u32| {
                if o > offset && o <= offset + count {
                    offset
                } else if o > offset + count {
                    o - count + new_len
                } else {
                    o
                }
            };
            if Gc::ptr_eq(b.sn, node) {
                r.so.set(cx, adj(b.so));
            }
            if Gc::ptr_eq(b.en, node) {
                r.eo.set(cx, adj(b.eo));
            }
            moved |= point_moved(cx, r, b);
        });
        if moved {
            crate::selection::text_changed(cx, doc);
        }
    }
}

/// DOM «split a Text node»: после вставки `new` за `node`, до усечения данных.
pub(crate) fn on_split<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    node: Gc<'s, Node>,
    new: Gc<'s, Node>,
    offset: u32,
    parent: Gc<'s, Node>,
) {
    let index = index_of(cx, node);
    let mut moved = false;
    live_ranges(cx, doc, &mut |cx, r| {
        let b0 = r.b(cx);
        let b = b0;
        if Gc::ptr_eq(b.sn, node) && b.so > offset {
            r.set_start_raw(cx, new, b.so - offset);
        }
        if Gc::ptr_eq(b.en, node) && b.eo > offset {
            r.set_end_raw(cx, new, b.eo - offset);
        }
        // Точку выделения `(parent, index+1)` Blink `SelectionEditor::DidSplitTextNode`
        // не сдвигает (переносит только точки внутри разрезанного узла).
        if !r.point {
            let b = r.b(cx);
            if Gc::ptr_eq(b.sn, parent) && b.so == index + 1 {
                r.so.set(cx, b.so + 1);
            }
            if Gc::ptr_eq(b.en, parent) && b.eo == index + 1 {
                r.eo.set(cx, b.eo + 1);
            }
        }
        moved |= point_moved(cx, r, b0);
    });
    if moved {
        crate::selection::text_changed(cx, doc);
    }
}

/// DOM «normalize»: текст `cur` вливается в `node` (длина `node` до слияния — `len`).
pub(crate) fn on_merge<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    node: Gc<'s, Node>,
    cur: Gc<'s, Node>,
    len: u32,
) {
    let Some(parent) = cur.parent(cx) else { return };
    let index = index_of(cx, cur);
    let mut moved = false;
    live_ranges(cx, doc, &mut |cx, r| {
        let b = r.b(cx);
        if Gc::ptr_eq(b.sn, cur) {
            r.set_start_raw(cx, node, b.so + len);
        } else if Gc::ptr_eq(b.sn, parent) && b.so == index {
            r.set_start_raw(cx, node, len);
        }
        if Gc::ptr_eq(b.en, cur) {
            r.set_end_raw(cx, node, b.eo + len);
        } else if Gc::ptr_eq(b.en, parent) && b.eo == index {
            r.set_end_raw(cx, node, len);
        }
        moved |= point_moved(cx, r, b);
    });
    if moved {
        crate::selection::text_changed(cx, doc);
    }
}

/// Точка выделения сдвинута правкой текста (Blink `SelectionEditor::DidFinishTextChange`).
fn point_moved<'s>(cx: &mut Scope<'s, '_>, r: Gc<'s, Range>, before: B<'s>) -> bool {
    if !r.point {
        return false;
    }
    let (n, o) = r.start_pt(cx);
    !Gc::ptr_eq(n, before.sn) || o != before.so
}

// --- алгоритмы содержимого ---

fn depth_of<'s>(cx: &mut Scope<'s, '_>, mut n: Gc<'s, Node>) -> usize {
    let mut d = 0;
    while let Some(p) = n.parent(cx) {
        d += 1;
        n = p;
    }
    d
}

/// Общий предок двух узлов одного дерева за O(глубина).
fn common_ancestor<'s>(cx: &mut Scope<'s, '_>, b: B<'s>) -> Gc<'s, Node> {
    let (mut x, mut y) = (b.sn, b.en);
    let (mut dx, mut dy) = (depth_of(cx, x), depth_of(cx, y));
    while dx > dy {
        x = x.parent(cx).unwrap_or(x);
        dx -= 1;
    }
    while dy > dx {
        y = y.parent(cx).unwrap_or(y);
        dy -= 1;
    }
    while !Gc::ptr_eq(x, y) {
        match (x.parent(cx), y.parent(cx)) {
            (Some(p), Some(q)) => {
                x = p;
                y = q;
            }
            _ => break,
        }
    }
    x
}

fn contained<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, b: B<'s>) -> bool {
    if !Gc::ptr_eq(root_of(cx, n), root_of(cx, b.sn)) {
        return false;
    }
    let len = node_len(cx, n);
    bp_cmp(cx, (n, 0), (b.sn, b.so)) > 0 && bp_cmp(cx, (n, len), (b.en, b.eo)) < 0
}

/// Путь от `from` вверх до ребёнка `ca` включительно (снизу вверх).
fn path_up<'s>(cx: &mut Scope<'s, '_>, from: Gc<'s, Node>, ca: Gc<'s, Node>) -> Gc<'s, NodeBag> {
    let out = bag(cx);
    let mut n = from;
    loop {
        out.v.push(cx, n);
        match n.parent(cx) {
            Some(p) if !Gc::ptr_eq(p, ca) => n = p,
            _ => break,
        }
    }
    out
}

/// Дети `parent` с номера `from` до `stop` (не включая; `None` — до конца), собранные заранее
/// (Blink `ProcessContentsBetweenOffsets`/`ProcessAncestorsAndTheirSiblings`: вектор узлов).
fn siblings_until<'s>(
    cx: &mut Scope<'s, '_>,
    first: Option<Gc<'s, Node>>,
    stop: Option<Gc<'s, Node>>,
    limit: Option<u32>,
) -> Gc<'s, NodeBag> {
    let out = bag(cx);
    let mut ch = first;
    let mut n = 0;
    while let Some(x) = ch {
        if stop.is_some_and(|s| Gc::ptr_eq(s, x)) || limit.is_some_and(|l| n >= l) {
            break;
        }
        out.v.push(cx, x);
        n += 1;
        ch = x.next_sibling(cx);
    }
    out
}

fn bag<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, NodeBag> {
    Gc::new(cx, NodeBag { v: MemberVec::new() })
}

/// Содержащиеся дети `ca` (в порядке дерева).
fn contained_children<'s>(cx: &mut Scope<'s, '_>, b: B<'s>, ca: Gc<'s, Node>) -> Gc<'s, NodeBag> {
    let out = bag(cx);
    let mut c = ca.first_child(cx);
    while let Some(ch) = c {
        if contained(cx, ch, b) {
            out.v.push(cx, ch);
        }
        c = ch.next_sibling(cx);
    }
    out
}

fn has_doctype<'s>(cx: &mut Scope<'s, '_>, bag: Gc<'s, NodeBag>) -> bool {
    let mut i = 0;
    while let Some(n) = bag.v.get(cx, i) {
        if matches!(n.kind, NodeKind::Doctype { .. }) {
            return true;
        }
        i += 1;
    }
    false
}

fn new_fragment<'s>(cx: &mut Scope<'s, '_>, near: Gc<'s, Node>) -> Gc<'s, Node> {
    let doc = doc_of(cx, near);
    Node::new_in(cx, doc, NodeKind::Fragment)
}

/// Blink `HighestAncestorUnderCommonRoot`: ребёнок `ca` на пути от `n` (у самого `ca` — нет).
fn highest_under<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, ca: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if Gc::ptr_eq(n, ca) {
        return None;
    }
    let path = path_up(cx, n, ca);
    path.v.get(cx, path.v.len(cx) - 1)
}

/// Позиция схлопывания после `extract`/`delete` (Blink `ProcessContents`): считается в момент
/// схлопывания, после обработки краёв, по частично выбранным узлам под общим предком; пока узел
/// ещё под предком — иначе позиция не меняется (`None`).
fn collapse_point<'s>(
    cx: &mut Scope<'s, '_>,
    ca: Gc<'s, Node>,
    partial_start: Option<Gc<'s, Node>>,
    partial_end: Option<Gc<'s, Node>>,
) -> Option<Pt<'s>> {
    if let Some(p) = partial_start.filter(|p| is_inclusive_ancestor(cx, ca, *p)) {
        let parent = p.parent(cx)?;
        return Some((parent, index_of(cx, p) + 1));
    }
    let p = partial_end.filter(|p| is_inclusive_ancestor(cx, ca, *p))?;
    let parent = p.parent(cx)?;
    Some((parent, index_of(cx, p)))
}

/// Что делать с содержимым диапазона.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Clone,
    Extract,
    Delete,
}

/// Узел `n` — в `into` (копия, перенос) или удалён (`Delete`), как Blink `Range::ProcessNodes`
/// (`appendChild`/`removeChild`). Удаление — у прежнего родителя `old`: узел, уведённый
/// обработчиками событий удаления, — `NotFoundError`; ход при этом продолжается (Blink не
/// прерывает цикл по `ExceptionState`), первое исключение копится в `err`.
fn take<'s>(
    cx: &mut Scope<'s, '_>,
    mode: Mode,
    n: Gc<'s, Node>,
    old: Gc<'s, Node>,
    into: Option<Gc<'s, Node>>,
    err: &mut Option<Error>,
) -> Fallible<()> {
    match (mode, into) {
        (Mode::Clone, Some(d)) => {
            let c = crate::tree::clone_node(cx, n, true);
            node::insert(cx, d, c, None);
            Ok(())
        }
        (Mode::Extract, Some(d)) => crate::tree::pre_insert(cx, n, d, None),
        _ => {
            let r = if n.parent(cx).is_some_and(|p| Gc::ptr_eq(p, old)) {
                crate::tree::removal_result(crate::tree::remove_node(cx, n, false))
            } else {
                Err(dom_err("NotFoundError", "The node to be removed is not a child of this node."))
            };
            if let Err(e) = r {
                err.get_or_insert(e);
            }
            Ok(())
        }
    }
}

fn shallow_into<'s>(cx: &mut Scope<'s, '_>, mode: Mode, n: Gc<'s, Node>, dest: Option<Gc<'s, Node>>) -> Option<Gc<'s, Node>> {
    if mode == Mode::Delete {
        return None;
    }
    let c = crate::tree::clone_node(cx, n, false);
    if let Some(d) = dest {
        node::insert(cx, d, c, None);
    }
    Some(c)
}

/// Содержимое одного символьного узла (`from`..`from+count`).
fn char_part<'s>(
    cx: &mut Scope<'s, '_>,
    mode: Mode,
    n: Gc<'s, Node>,
    from: u32,
    count: u32,
    dest: Option<Gc<'s, Node>>,
) -> Option<Gc<'s, Node>> {
    let c = shallow_into(cx, mode, n, dest);
    if let Some(c) = c {
        let s = substring(cx, n, from, count);
        c.set_data(cx, s);
    }
    if mode != Mode::Clone {
        char_replace(cx, n, from, count, "");
    }
    c
}

/// Начало диапазона снизу вверх: клон ребёнка общего предка, содержащего начало.
fn start_chain<'s>(
    cx: &mut Scope<'s, '_>,
    mode: Mode,
    b: B<'s>,
    ca: Gc<'s, Node>,
    err: &mut Option<Error>,
) -> Fallible<Option<Gc<'s, Node>>> {
    let path = path_up(cx, b.sn, ca);
    let sn = b.sn;
    let mut cl = if is_char(&sn) {
        let len = node_len(cx, sn);
        char_part(cx, mode, sn, b.so, len.saturating_sub(b.so), None)
    } else {
        let c = shallow_into(cx, mode, sn, None);
        let mut ch = sn.first_child(cx);
        for _ in 0..b.so {
            ch = ch.and_then(|x| x.next_sibling(cx));
        }
        let nodes = siblings_until(cx, ch, None, None);
        let mut i = 0;
        while let Some(x) = nodes.v.get(cx, i) {
            take(cx, mode, x, sn, c, err)?;
            i += 1;
        }
        c
    };
    let mut i = 1;
    while let (Some(parent), Some(node)) = (path.v.get(cx, i), path.v.get(cx, i - 1)) {
        let c2 = shallow_into(cx, mode, parent, None);
        if let (Some(c2), Some(inner)) = (c2, cl) {
            node::insert(cx, c2, inner, None);
        }
        let first = node.next_sibling(cx);
        let nodes = siblings_until(cx, first, None, None);
        let mut j = 0;
        while let Some(x) = nodes.v.get(cx, j) {
            if !(mode == Mode::Delete && !x.parent(cx).is_some_and(|p| Gc::ptr_eq(p, parent))) {
                take(cx, mode, x, parent, c2, err)?;
            }
            j += 1;
        }
        cl = c2;
        i += 1;
    }
    Ok(cl)
}

/// Конец диапазона сверху вниз (порядок шагов DOM). Возвращает верхний клон цепочки, не
/// вставленный никуда: Blink `ProcessContents` добавляет правую часть во фрагмент последней.
fn end_chain<'s>(
    cx: &mut Scope<'s, '_>,
    mode: Mode,
    b: B<'s>,
    ca: Gc<'s, Node>,
    err: &mut Option<Error>,
) -> Fallible<Option<Gc<'s, Node>>> {
    let path = path_up(cx, b.en, ca);
    let mut dest: Option<Gc<'s, Node>> = None;
    let mut top = None;
    let len = path.v.len(cx);
    let mut i = len;
    while i > 0 {
        i -= 1;
        let Some(node) = path.v.get(cx, i) else { break };
        if i == 0 {
            if is_char(&node) {
                let c = char_part(cx, mode, node, 0, b.eo, dest);
                if i + 1 == len {
                    top = c;
                }
            } else {
                let cl = shallow_into(cx, mode, node, dest);
                if i + 1 == len {
                    top = cl;
                }
                let first = node.first_child(cx);
                let nodes = siblings_until(cx, first, None, Some(b.eo));
                let mut j = 0;
                while let Some(x) = nodes.v.get(cx, j) {
                    take(cx, mode, x, node, cl, err)?;
                    j += 1;
                }
            }
        } else {
            let cl = shallow_into(cx, mode, node, dest);
            if i + 1 == len {
                top = cl;
            }
            let stop = path.v.get(cx, i - 1);
            let first = node.first_child(cx);
            let nodes = siblings_until(cx, first, stop, None);
            let mut j = 0;
            while let Some(x) = nodes.v.get(cx, j) {
                // Blink `ProcessAncestorsAndTheirSiblings`: узел, уведённый обработчиком, при
                // удалении молча пропускается.
                if !(mode == Mode::Delete && !x.parent(cx).is_some_and(|p| Gc::ptr_eq(p, node))) {
                    take(cx, mode, x, node, cl, err)?;
                }
                j += 1;
            }
            dest = cl;
        }
    }
    Ok(top)
}

/// Общий ход `cloneContents`/`extractContents`/`deleteContents` (DOM §5) без рекурсии, в порядке
/// Blink `Range::ProcessContents`: левая и правая части, при исключении — выход (ни схлопывания,
/// ни средних узлов); затем `collapse` (схлопывание диапазона), левая часть во фрагмент, средние
/// узлы, правая часть.
fn process<'s>(
    cx: &mut Scope<'s, '_>,
    mode: Mode,
    b: B<'s>,
    collapse: &mut dyn FnMut(&mut Scope<'s, '_>, Option<Pt<'s>>),
) -> Fallible<Option<Gc<'s, Node>>> {
    let frag = (mode != Mode::Delete).then(|| new_fragment(cx, b.sn));
    if Gc::ptr_eq(b.sn, b.en) && b.so == b.eo {
        collapse(cx, Some((b.sn, b.so)));
        return Ok(frag);
    }
    if Gc::ptr_eq(b.sn, b.en) && is_char(&b.sn) {
        char_part(cx, mode, b.sn, b.so, b.eo - b.so, frag);
        collapse(cx, Some((b.sn, b.so)));
        return Ok(frag);
    }
    let ca = common_ancestor(cx, b);
    let start = !is_inclusive_ancestor(cx, b.sn, b.en);
    let end = !is_inclusive_ancestor(cx, b.en, b.sn);
    let partial_start = highest_under(cx, b.sn, ca);
    let partial_end = highest_under(cx, b.en, ca);
    let cc = contained_children(cx, b, ca);
    if mode != Mode::Delete && has_doctype(cx, cc) {
        return Err(hierarchy(if mode == Mode::Clone {
            "Nodes of type 'html' may not be inserted inside nodes of type '#document-fragment'."
        } else {
            "The Range contains a doctype node."
        }));
    }
    let mut err = None;
    let left = if start { start_chain(cx, mode, b, ca, &mut err)? } else { None };
    let right = if end { end_chain(cx, mode, b, ca, &mut err)? } else { None };
    if let Some(e) = err {
        return Err(e);
    }
    let point = collapse_point(cx, ca, partial_start, partial_end);
    collapse(cx, point);
    if let (Some(f), Some(l)) = (frag, left) {
        node::insert(cx, f, l, None);
    }
    let mut i = 0;
    while let Some(n) = cc.v.get(cx, i) {
        take(cx, mode, n, ca, frag, &mut err)?;
        i += 1;
    }
    if let (Some(f), Some(r)) = (frag, right) {
        node::insert(cx, f, r, None);
    }
    match err {
        Some(e) => Err(e),
        None => Ok(frag),
    }
}

fn clone_contents<'s>(cx: &mut Scope<'s, '_>, b: B<'s>) -> Fallible<Gc<'s, Node>> {
    Ok(process(cx, Mode::Clone, b, &mut |_, _| {})?.expect("фрагмент"))
}

fn contextual_fragment<'s>(cx: &mut Scope<'s, '_>, start: Gc<'s, Node>, html: &str) -> Gc<'s, Node> {
    let ctx = match start.kind {
        NodeKind::Document { .. } | NodeKind::Fragment => None,
        NodeKind::Element { .. } => Some(start),
        _ => start.parent(cx).filter(|p| p.is_element()),
    };
    let ctx = match ctx {
        Some(c) if !c.is_html_element("html") => c,
        _ => {
            let doc = doc_of(cx, start);
            let body = Node::new_element(
                cx,
                html5ever::QualName::new(None, html5ever::ns!(html), html5ever::local_name!("body")),
                Vec::new(),
            );
            body.set_owner(cx, doc);
            body
        }
    };
    crate::element::fragment_in(cx, ctx, html, crate::script::Created::Contextual, false)
}

fn current_document<'s>(cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
    let w = node::current_window(cx)?;
    Some(w.document(cx))
}

/// Узел после `n` без его потомков (Blink `NodeTraversal::NextSkippingChildren`).
pub(crate) fn next_skipping_children<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = n;
    loop {
        if let Some(s) = cur.next_sibling(cx) {
            return Some(s);
        }
        cur = cur.parent(cx)?;
    }
}

fn child_at<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, offset: u32) -> Option<Gc<'s, Node>> {
    let mut c = n.first_child(cx);
    for _ in 0..offset {
        c = c?.next_sibling(cx);
    }
    c
}

/// Blink `Range::GetBorderAndTextQuads` (CSSOM View `getClientRects`) в координатах окна: от
/// первого узла диапазона (`NodeAsRangeFirstNode`) до узла за последним (`NodeAsRangePastLastNode`)
/// — рамки элементов, выбранных целиком и не вложенных в выбранный (элемент, содержащий границу
/// диапазона, не выбран), и текст каждого текстового узла (у граничных — часть диапазона).
fn border_and_text_rects<'s>(cx: &mut Scope<'s, '_>, b: B<'s>) -> Vec<[f64; 4]> {
    let first = if b.sn.is_char_data() {
        Some(b.sn)
    } else if let Some(c) = child_at(cx, b.sn, b.so) {
        Some(c)
    } else if b.so == 0 {
        Some(b.sn)
    } else {
        next_skipping_children(cx, b.sn)
    };
    let stop = if b.en.is_char_data() { next_skipping_children(cx, b.en) } else { child_at(cx, b.en, b.eo).or_else(|| next_skipping_children(cx, b.en)) };
    let root = root_of(cx, b.sn);
    let selected = |cx: &mut Scope<'s, '_>, n: Gc<'s, Node>| {
        n.is_element() && !is_inclusive_ancestor(cx, n, b.sn) && !is_inclusive_ancestor(cx, n, b.en)
    };
    let mut out = Vec::new();
    let mut cur = first;
    while let Some(n) = cur {
        if stop.is_some_and(|s| Gc::ptr_eq(s, n)) {
            break;
        }
        let rects = if n.is_element() {
            let top = selected(cx, n) && !n.parent(cx).is_some_and(|p| selected(cx, p));
            if top { crate::node_geometry::element_rects(cx, n) } else { Vec::new() }
        } else if n.is_text() {
            let from = if Gc::ptr_eq(n, b.sn) { b.so } else { 0 };
            let to = if Gc::ptr_eq(n, b.en) { b.eo } else { u32::MAX };
            crate::node_geometry::text_part_rects(cx, n, from, to)
        } else {
            Vec::new()
        };
        out.extend(rects.into_iter().map(crate::geometry::rect_values));
        cur = next_in_tree(cx, n, root);
    }
    out
}

impl AbstractRangeMethods<Dom> for Range {
    fn start_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.so.get(cx)
    }
    fn end_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.eo.get(cx)
    }
    fn collapsed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        let b = this.b(cx);
        Gc::ptr_eq(b.sn, b.en) && b.so == b.eo
    }
}

impl NodeRangeMethods<Dom> for Range {
    fn start_container<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        this.b(cx).sn
    }
    fn end_container<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        this.b(cx).en
    }
}

impl RangeMethods<Dom> for Range {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        let doc = current_document(cx).expect("у окна есть документ");
        Ok(Range::live(cx, doc, 0))
    }

    fn common_ancestor_container<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        let b = this.b(cx);
        common_ancestor(cx, b)
    }

    fn set_start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, offset: u32) -> Fallible<()> {
        Self::set_bound(this, cx, node, offset, true)
    }

    fn set_end<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, offset: u32) -> Fallible<()> {
        Self::set_bound(this, cx, node, offset, false)
    }

    fn set_start_before<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Fallible<()> {
        let p = node.parent(cx).ok_or_else(no_parent)?;
        let i = index_of(cx, node);
        Self::set_bound(this, cx, p, i, true)
    }

    fn set_start_after<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Fallible<()> {
        let p = node.parent(cx).ok_or_else(no_parent)?;
        let i = index_of(cx, node) + 1;
        Self::set_bound(this, cx, p, i, true)
    }

    fn set_end_before<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Fallible<()> {
        let p = node.parent(cx).ok_or_else(no_parent)?;
        let i = index_of(cx, node);
        Self::set_bound(this, cx, p, i, false)
    }

    fn set_end_after<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Fallible<()> {
        let p = node.parent(cx).ok_or_else(no_parent)?;
        let i = index_of(cx, node) + 1;
        Self::set_bound(this, cx, p, i, false)
    }

    fn collapse<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, to_start: bool) {
        let b = this.b(cx);
        let old_doc = this.owner_document(cx);
        if to_start {
            this.set_end_raw(cx, b.sn, b.so);
        } else {
            this.set_start_raw(cx, b.en, b.eo);
        }
        crate::selection::range_updated(cx, this, old_doc, None);
    }

    fn select_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Fallible<()> {
        Self::select(this, cx, node)
    }

    fn select_node_contents<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Fallible<()> {
        check_node(&node)?;
        let old_doc = Self::rehome(this, cx, node);
        let len = node_len(cx, node);
        this.set_start_raw(cx, node, 0);
        this.set_end_raw(cx, node, len);
        crate::selection::range_updated(cx, this, old_doc, None);
        Ok(())
    }

    fn compare_boundary_points<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        how: u16,
        source_range: Gc<'s, Range>,
    ) -> Fallible<i16> {
        if how > 3 {
            return Err(dom_err(
                "NotSupportedError",
                "The comparison method provided must be one of 'START_TO_START', 'START_TO_END', 'END_TO_END', or 'END_TO_START'.",
            ));
        }
        let (a, s) = (this.b(cx), source_range.b(cx));
        if !Gc::ptr_eq(root_of(cx, a.sn), root_of(cx, s.sn)) {
            return Err(dom_err(
                "WrongDocumentError",
                "The source range is in a different document than this range.",
            ));
        }
        let (p, q) = match how {
            0 => ((a.sn, a.so), (s.sn, s.so)),
            1 => ((a.en, a.eo), (s.sn, s.so)),
            2 => ((a.en, a.eo), (s.en, s.eo)),
            _ => ((a.sn, a.so), (s.en, s.eo)),
        };
        Ok(i16::from(bp_cmp(cx, p, q)))
    }

    fn delete_contents<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        let b = this.b(cx);
        process(cx, Mode::Delete, b, &mut |cx, p| this.collapse_to(cx, p)).map(|_| ())
    }

    fn extract_contents<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Node>> {
        let b = this.b(cx);
        Ok(process(cx, Mode::Extract, b, &mut |cx, p| this.collapse_to(cx, p))?.expect("фрагмент"))
    }

    fn clone_contents<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Node>> {
        let b = this.b(cx);
        clone_contents(cx, b)
    }

    fn insert_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Fallible<()> {
        let b = this.b(cx);
        let sn = b.sn;
        if matches!(sn.kind, NodeKind::Comment | NodeKind::Pi { .. }) {
            return Err(hierarchy(&format!(
                "Nodes of type '{}' may not be inserted inside nodes of type '{}'.",
                node_name(cx, node),
                node_name(cx, sn)
            )));
        }
        if sn.is_text() && sn.parent(cx).is_none() {
            return Err(hierarchy(
                "This operation would split a text node, but there's no parent into which to insert.",
            ));
        }
        if Gc::ptr_eq(sn, node) {
            return Err(hierarchy(
                "Unable to insert a node into a Range starting from the node itself.",
            ));
        }
        let mut reference = if sn.is_text() {
            Some(sn)
        } else {
            let mut c = sn.first_child(cx);
            for _ in 0..b.so {
                c = c.and_then(|x| x.next_sibling(cx));
            }
            c
        };
        let parent = match reference {
            Some(r) => r.parent(cx).unwrap_or(sn),
            None => sn,
        };
        crate::tree::check_insert(cx, node, parent, reference)?;
        if sn.is_text() {
            reference = Some(crate::document::split_text(cx, sn, b.so)?);
        }
        if reference.is_some_and(|r| Gc::ptr_eq(r, node)) {
            reference = node.next_sibling(cx);
        }
        crate::tree::removal_result(crate::tree::remove_node(cx, node, false))?;
        let new_off = match reference {
            Some(r) => index_of(cx, r),
            None => node_len(cx, parent),
        } + if matches!(node.kind, NodeKind::Fragment) { node_len(cx, node) } else { 1 };
        crate::tree::pre_insert(cx, node, parent, reference)?;
        let b = this.b(cx);
        if Gc::ptr_eq(b.sn, b.en) && b.so == b.eo {
            this.set_end_raw(cx, parent, new_off);
        }
        Ok(())
    }

    fn surround_contents<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, new_parent: Gc<'s, Node>) -> Fallible<()> {
        let b = this.b(cx);
        // Частично содержащиеся узлы — предки границ ниже общего предка.
        let ca = common_ancestor(cx, b);
        for (from, other) in [(b.sn, b.en), (b.en, b.sn)] {
            if is_inclusive_ancestor(cx, from, other) {
                continue;
            }
            let path = path_up(cx, from, ca);
            let mut i = 0;
            while let Some(x) = path.v.get(cx, i) {
                if !x.is_text() {
                    return Err(dom_err(
                        "InvalidStateError",
                        "The Range has partially selected a non-Text node.",
                    ));
                }
                i += 1;
            }
        }
        if matches!(
            new_parent.kind,
            NodeKind::Document { .. } | NodeKind::Doctype { .. } | NodeKind::Fragment
        ) {
            return Err(dom_err(
                "InvalidNodeTypeError",
                format!("The node provided is of type '{}'.", node_name(cx, new_parent)),
            ));
        }
        let frag = Self::extract_contents(this, cx)?;
        crate::tree::replace_all(cx, new_parent, None);
        Self::insert_node(this, cx, new_parent)?;
        crate::tree::pre_insert(cx, frag, new_parent, None)?;
        Self::select(this, cx, new_parent)
    }

    fn clone_range<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Range> {
        let b = this.b(cx);
        let r = Range::live(cx, b.sn, b.so);
        r.set_end_raw(cx, b.en, b.eo);
        r
    }

    /// DOM: «detach() — ничего не делает».
    fn detach<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) {}

    fn is_point_in_range<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        node: Gc<'s, Node>,
        offset: u32,
    ) -> Fallible<bool> {
        let b = this.b(cx);
        if !Gc::ptr_eq(root_of(cx, node), root_of(cx, b.sn)) {
            return Ok(false);
        }
        check_node(&node)?;
        check_offset(cx, node, offset)?;
        Ok(bp_cmp(cx, (node, offset), (b.sn, b.so)) >= 0 && bp_cmp(cx, (node, offset), (b.en, b.eo)) <= 0)
    }

    fn compare_point<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        node: Gc<'s, Node>,
        offset: u32,
    ) -> Fallible<i16> {
        let b = this.b(cx);
        if !Gc::ptr_eq(root_of(cx, node), root_of(cx, b.sn)) {
            return Err(dom_err(
                "WrongDocumentError",
                "The node provided and the Range are not in the same tree.",
            ));
        }
        check_node(&node)?;
        check_offset(cx, node, offset)?;
        if bp_cmp(cx, (node, offset), (b.sn, b.so)) < 0 {
            return Ok(-1);
        }
        if bp_cmp(cx, (node, offset), (b.en, b.eo)) > 0 {
            return Ok(1);
        }
        Ok(0)
    }

    fn intersects_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Fallible<bool> {
        let b = this.b(cx);
        if !Gc::ptr_eq(root_of(cx, node), root_of(cx, b.sn)) {
            return Ok(false);
        }
        let Some(p) = node.parent(cx) else {
            return Ok(true);
        };
        let o = index_of(cx, node);
        Ok(bp_cmp(cx, (p, o), (b.en, b.eo)) < 0 && bp_cmp(cx, (p, o + 1), (b.sn, b.so)) > 0)
    }

    fn to_string<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let b = this.b(cx);
        let mut s = String::new();
        if Gc::ptr_eq(b.sn, b.en) && b.sn.is_text() {
            return substring(cx, b.sn, b.so, b.eo.saturating_sub(b.so));
        }
        if b.sn.is_text() {
            let len = node_len(cx, b.sn);
            s.push_str(&substring(cx, b.sn, b.so, len.saturating_sub(b.so)));
        }
        let ca = common_ancestor(cx, b);
        let mut cur = next_in_tree(cx, ca, ca);
        while let Some(n) = cur {
            if n.is_text() && contained(cx, n, b) {
                s.push_str(&n.data(cx));
            }
            cur = next_in_tree(cx, n, ca);
        }
        if b.en.is_text() {
            s.push_str(&substring(cx, b.en, 0, b.eo));
        }
        s
    }

    /// CSSOM View §6.1 (Blink `Range::getClientRects`): рамки выбранных целиком элементов и текст
    /// по строкам; свёрнутый на элементе, без раскладки и вне документа — пусто.
    fn get_client_rects<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomRectList> {
        let b = this.b(cx);
        let v = border_and_text_rects(cx, b);
        crate::DomRectList::new(cx, &v)
    }

    /// Blink `Range::BoundingRect`: объединение непустых прямоугольников `getClientRects`; все
    /// пусты — первый из них; прямоугольников нет — нули.
    fn get_bounding_client_rect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomRect> {
        let b = this.b(cx);
        let v = border_and_text_rects(cx, b);
        let mut r = [0.0; 4];
        for q in &v {
            // `gfx::RectF::Union`: пустой левый берёт правый целиком, пустой правый пропускается.
            if r[2] <= 0.0 || r[3] <= 0.0 {
                r = *q;
            } else if q[2] > 0.0 && q[3] > 0.0 {
                let (x, y) = (r[0].min(q[0]), r[1].min(q[1]));
                r = [x, y, (r[0] + r[2]).max(q[0] + q[2]) - x, (r[1] + r[3]).max(q[1] + q[3]) - y];
            }
        }
        if (r[2] <= 0.0 || r[3] <= 0.0) && let Some(first) = v.first() {
            r = *first;
        }
        crate::DomRect::new(cx, true, r)
    }

    fn create_contextual_fragment<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        fragment: String,
    ) -> Fallible<Gc<'s, Node>> {
        let b = this.b(cx);
        Ok(contextual_fragment(cx, b.sn, &fragment))
    }
}

impl StaticRangeMethods<Dom> for Range {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, init: StaticRangeInit<'s, Dom>) -> Fallible<Gc<'s, Self>> {
        let bad = |n: &Node| matches!(n.kind, NodeKind::Doctype { .. } | NodeKind::Attr { .. });
        if bad(&init.start_container) || bad(&init.end_container) {
            return Err(dom_err(
                "InvalidNodeTypeError",
                "Neither startContainer nor endContainer can be a DocumentType or Attribute node.",
            ));
        }
        let r = Range::alloc(cx, true, false);
        r.set_start_raw(cx, init.start_container, init.start_offset);
        r.set_end_raw(cx, init.end_container, init.end_offset);
        Ok(r)
    }
}

/// `document.createRange()`.
pub(crate) fn create_range<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Gc<'s, Range> {
    Range::live(cx, doc, 0)
}
