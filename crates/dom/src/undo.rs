// Copyright 2005 Apple Computer, Inc., 2012 Google Inc. (Blink `core/editing/commands/undo_stack.cc`,
// `undo_step.cc`, `typing_command.cc`; BSD-3-Clause, см. LICENSE Chromium). Перенос на Rust —
// Untra (ADR 010 п. 5).
//! Стек отмены правок пользователя (Blink `UndoStack`, `UndoStep`): шаги полей ввода и
//! `contenteditable` документа, `historyUndo`/`historyRedo`.
//!
//! Шаг поля — замена куска значения. Шаг `contenteditable` — прежнее и новое состояние
//! затронутых узлов корня правки (текст или список детей): узлы возвращаются те же самые, как у
//! `SimpleEditCommand::DoUnapply`. Подряд идущий набор (вставка, удаление, перевод строки) —
//! один шаг, пока набор открыт; закрывает его любая смена выделения, кроме самой правки
//! (`TypingCommand::CloseTyping`), а вставка из буфера и вырезание — всегда отдельные шаги.

use crate::mutation::NodeBag;
use crate::node::{Node, address, doc_of};
use crate::range::Pt;
use crate::{rich_edit, text_edit};
use std::collections::{HashMap, HashSet};
use untra_js::{Gc, GcCell, Member, MemberVec, Scope, Trace};

/// `kMaximumUndoStackDepth`.
const MAX_DEPTH: usize = 1000;

#[derive(Trace)]
pub(crate) struct UndoStack {
    undo: MemberVec<Step>,
    redo: MemberVec<Step>,
    /// Последний шаг — незакрытый набор (`TypingCommand::IsOpenForMoreTyping`).
    #[no_trace]
    typing: GcCell<bool>,
}

/// Правка поля: в `len` единицах нового значения на месте `start` стоит `inserted` вместо `removed`.
#[derive(Clone, Default)]
struct Field {
    /// Тип поля: его смена пересоздаёт внутренний редактор ([`top`]).
    ty: &'static str,
    start: usize,
    removed: Vec<u16>,
    inserted: Vec<u16>,
    len: usize,
    before: (u32, u32, u8),
    after: (u32, u32, u8),
}

#[derive(Trace)]
struct Step {
    root: Member<Node>,
    #[no_trace]
    field: Option<Field>,
    edits: MemberVec<NodeEdit>,
    before: Member<Points>,
    after: Member<Points>,
}

/// Точки выделения документа.
#[derive(Trace)]
struct Points {
    anchor: Member<Node>,
    focus: Member<Node>,
    #[no_trace]
    offsets: (u32, u32),
}

/// Состояние узла: данные текста или дети.
#[derive(Trace)]
struct State {
    #[no_trace]
    text: Option<String>,
    children: MemberVec<Node>,
}

/// Узел, затронутый правкой. `before` пуст у узла, созданного самой правкой.
#[derive(Trace)]
struct NodeEdit {
    node: Member<Node>,
    before: Member<State>,
    after: Member<State>,
}

/// Снимок корня правки до изменения ([`begin`]).
#[derive(Trace)]
pub(crate) struct Snapshot {
    nodes: MemberVec<NodeEdit>,
    points: Member<Points>,
    #[no_trace]
    typing: bool,
}

/// Правка продолжает набор: всё, кроме вставки из буфера, перетаскивания и вырезания.
fn is_typing(input_type: &str) -> bool {
    !matches!(input_type, "insertFromPaste" | "insertFromDrop" | "deleteByCut" | "deleteByDrag")
}

fn stack<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, UndoStack>> {
    doc.rare(cx)?.undo.get(cx)
}

fn ensure_stack<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Gc<'s, UndoStack> {
    if let Some(s) = stack(cx, doc) {
        return s;
    }
    let s = Gc::new(cx, UndoStack { undo: MemberVec::new(), redo: MemberVec::new(), typing: GcCell::new(false) });
    doc.ensure_rare(cx).undo.set(cx, Some(s));
    s
}

/// Blink `TypingCommand::CloseTyping`: следующий набор — новый шаг.
pub(crate) fn close_typing<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    if let Some(s) = stack(cx, doc) {
        s.typing.set(cx, false);
    }
}

/// Набор открыт. Берётся до правки: запись нового выделения его закрывает.
pub(crate) fn typing_open<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> bool {
    doc_of(cx, node).and_then(|d| stack(cx, d)).is_some_and(|s| s.typing.get(cx))
}

/// Верхний шаг с корнем в документе. Шаги убранных корней снимаются (Blink
/// `UndoStack::ElementRemoved`), как и шаги поля, сменившего тип: вместе с типом Blink убирает
/// внутренний редактор (`HTMLInputElement::UpdateType`).
fn top<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, redo: bool) -> Option<Gc<'s, Step>> {
    let s = stack(cx, doc)?;
    let list = if redo { &s.redo } else { &s.undo };
    while let Some(last) = list.len(cx).checked_sub(1) {
        let step = list.get(cx, last)?;
        if let Some(root) = step.root.get(cx)
            && crate::shadow::is_connected(cx, root)
            && doc_of(cx, root).is_some_and(|d| Gc::ptr_eq(d, doc))
            && step.field.as_ref().is_none_or(|f| f.ty == crate::forms::input_type(cx, root))
        {
            return Some(step);
        }
        list.remove(cx, last);
        s.typing.set(cx, false);
    }
    None
}

fn drain(cx: &mut Scope<'_, '_>, list: &MemberVec<Step>) {
    while let Some(last) = list.len(cx).checked_sub(1) {
        list.remove(cx, last);
    }
}

/// Blink `UndoStack::RegisterUndoStep`: шаг `step` вместо верхнего (`merged`) или поверх него.
fn register<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, step: Gc<'s, Step>, merged: bool, typing: bool) {
    let s = ensure_stack(cx, doc);
    if merged && let Some(last) = s.undo.len(cx).checked_sub(1) {
        s.undo.remove(cx, last);
    }
    if s.undo.len(cx) == MAX_DEPTH {
        s.undo.remove(cx, 0);
    }
    s.undo.push(cx, step);
    drain(cx, &s.redo);
    s.typing.set(cx, typing);
}

// ---------- поле ввода ----------

/// Наименьшая замена, дающая `new` из `old`.
fn diff(old: &[u16], new: &[u16]) -> Field {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    Field {
        start,
        removed: old[start..old.len() - tail].to_vec(),
        inserted: new[start..new.len() - tail].to_vec(),
        len: new.len(),
        ..Field::default()
    }
}

impl Field {
    /// Значение до правки; `None` — значение с тех пор сменил сценарий (Blink: он создаёт новый
    /// текстовый узел внутреннего редактора, прежний шаг до него не достаёт).
    fn undone(&self, now: &[u16]) -> Option<Vec<u16>> {
        let end = self.start + self.inserted.len();
        if now.len() != self.len || now.get(self.start..end)? != self.inserted.as_slice() {
            return None;
        }
        Some([&now[..self.start], &self.removed, &now[end..]].concat())
    }

    fn redone(&self, now: &[u16]) -> Option<Vec<u16>> {
        let end = self.start + self.removed.len();
        if now.len() + self.inserted.len() != self.len + self.removed.len()
            || now.get(self.start..end)? != self.removed.as_slice()
        {
            return None;
        }
        Some([&now[..self.start], &self.inserted, &now[end..]].concat())
    }
}

/// Поле `el` изменено пользователем: `old` и `before` — прежние значение и выделение, `open` —
/// [`typing_open`] до правки. Вызывается до события `input`.
pub(crate) fn record_field<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    old: &[u16],
    before: (u32, u32, u8),
    input_type: &str,
    open: bool,
) {
    let Some(doc) = doc_of(cx, el) else { return };
    let new: Vec<u16> = text_edit::editor_text(cx, el).encode_utf16().collect();
    let after = text_edit::selection(cx, el);
    let typing = is_typing(input_type);
    let last = if open && typing { top(cx, doc, false) } else { None };
    let last = last.filter(|s| s.root.get(cx).is_some_and(|r| Gc::ptr_eq(r, el)));
    let ty = crate::forms::input_type(cx, el);
    let merged = last.and_then(|s| {
        let f = s.field.as_ref()?;
        f.undone(old).map(|first| Field { ty, before: f.before, after, ..diff(&first, &new) })
    });
    let is_merged = merged.is_some();
    let field = merged.unwrap_or_else(|| Field { ty, before, after, ..diff(old, &new) });
    let step = Gc::new(
        cx,
        Step {
            root: Member::empty(),
            field: Some(field),
            edits: MemberVec::new(),
            before: Member::empty(),
            after: Member::empty(),
        },
    );
    step.root.set(cx, Some(el));
    register(cx, doc, step, is_merged, typing);
}

// ---------- contenteditable ----------

fn state_of<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Gc<'s, State> {
    let text = (!n.is_element()).then(|| n.data(cx));
    let st = Gc::new(cx, State { text, children: MemberVec::new() });
    let mut c = n.first_child(cx);
    while let Some(ch) = c {
        st.children.push(cx, ch);
        c = ch.next_sibling(cx);
    }
    st
}

fn unchanged<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, st: Gc<'s, State>) -> bool {
    if let Some(t) = &st.text {
        return n.data(cx) == *t;
    }
    let mut c = n.first_child(cx);
    for i in 0..st.children.len(cx) {
        match (c, st.children.get(cx, i)) {
            (Some(a), Some(b)) if Gc::ptr_eq(a, b) => c = a.next_sibling(cx),
            _ => return false,
        }
    }
    c.is_none()
}

fn new_edit<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    before: Option<Gc<'s, State>>,
    after: Option<Gc<'s, State>>,
) -> Gc<'s, NodeEdit> {
    let e = Gc::new(cx, NodeEdit { node: Member::empty(), before: Member::empty(), after: Member::empty() });
    e.node.set(cx, Some(node));
    e.before.set(cx, before);
    e.after.set(cx, after);
    e
}

fn points<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Points>> {
    let (a, f) = crate::selection::points_of(cx, doc)?;
    let p = Gc::new(cx, Points { anchor: Member::empty(), focus: Member::empty(), offsets: (a.1, f.1) });
    p.anchor.set(cx, Some(a.0));
    p.focus.set(cx, Some(f.0));
    Some(p)
}

/// Следующий узел поддерева `root` в порядке документа.
fn next_in<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if let Some(c) = n.first_child(cx) {
        return Some(c);
    }
    let mut n = n;
    loop {
        if Gc::ptr_eq(n, root) {
            return None;
        }
        if let Some(s) = n.next_sibling(cx) {
            return Some(s);
        }
        n = n.parent(cx)?;
    }
}

/// Снимок корня правки `host` перед изменением.
pub(crate) fn begin<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>) -> Gc<'s, Snapshot> {
    let typing = typing_open(cx, host);
    let snap = Gc::new(cx, Snapshot { nodes: MemberVec::new(), points: Member::empty(), typing });
    let sel = doc_of(cx, host).and_then(|d| points(cx, d));
    snap.points.set(cx, sel);
    let mut c = Some(host);
    while let Some(n) = c {
        let st = state_of(cx, n);
        let e = new_edit(cx, n, Some(st), None);
        snap.nodes.push(cx, e);
        c = next_in(cx, n, host);
    }
    snap
}

/// Места правок списка по адресу узла: узлы держит сам список.
fn by_node(cx: &mut Scope<'_, '_>, list: &MemberVec<NodeEdit>) -> HashMap<usize, usize> {
    (0..list.len(cx))
        .filter_map(|i| {
            let e = list.get(cx, i)?;
            Some((address(e.node.get(cx)?), i))
        })
        .collect()
}

/// Корень `host` изменён правкой `input_type`, выделение уже новое. Вызывается до события `input`.
pub(crate) fn record<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, snap: Gc<'s, Snapshot>, input_type: &str) {
    let Some(doc) = doc_of(cx, host) else { return };
    let step = Gc::new(
        cx,
        Step { root: Member::empty(), field: None, edits: MemberVec::new(), before: Member::empty(), after: Member::empty() },
    );
    step.root.set(cx, Some(host));
    // Изменённые узлы снимка, затем созданные правкой: они достижимы только через детей изменённых.
    let fresh = Gc::new(cx, NodeBag { v: MemberVec::new() });
    for i in 0..snap.nodes.len(cx) {
        let Some(e) = snap.nodes.get(cx, i) else { continue };
        let (Some(n), Some(old)) = (e.node.get(cx), e.before.get(cx)) else { continue };
        if unchanged(cx, n, old) {
            continue;
        }
        let now = state_of(cx, n);
        e.after.set(cx, Some(now));
        step.edits.push(cx, e);
        for j in 0..now.children.len(cx) {
            if let Some(c) = now.children.get(cx, j) {
                fresh.v.push(cx, c);
            }
        }
    }
    let mut known: HashSet<usize> = by_node(cx, &snap.nodes).into_keys().collect();
    let mut i = 0;
    while let Some(n) = fresh.v.get(cx, i) {
        i += 1;
        if !known.insert(address(n)) {
            continue;
        }
        let now = state_of(cx, n);
        let e = new_edit(cx, n, None, Some(now));
        step.edits.push(cx, e);
        for j in 0..now.children.len(cx) {
            if let Some(c) = now.children.get(cx, j) {
                fresh.v.push(cx, c);
            }
        }
    }
    let before = snap.points.get(cx);
    step.before.set(cx, before);
    let after = points(cx, doc);
    step.after.set(cx, after);

    let typing = is_typing(input_type);
    let last = if snap.typing && typing { top(cx, doc, false) } else { None };
    let last = last.filter(|s| s.field.is_none() && s.root.get(cx).is_some_and(|r| Gc::ptr_eq(r, host)));
    if let Some(last) = last {
        merge(cx, last, step);
    }
    register(cx, doc, step, last.is_some(), typing);
}

/// Дополняет `step` прежним шагом `last`: исходное состояние — его, конечное — `step`.
fn merge<'s>(cx: &mut Scope<'s, '_>, last: Gc<'s, Step>, step: Gc<'s, Step>) {
    let before = last.before.get(cx);
    step.before.set(cx, before);
    let changed = by_node(cx, &step.edits);
    for i in 0..last.edits.len(cx) {
        let Some(old) = last.edits.get(cx, i) else { continue };
        let Some(node) = old.node.get(cx) else { continue };
        match changed.get(&address(node)).and_then(|&at| step.edits.get(cx, at)) {
            Some(e) => {
                let st = old.before.get(cx);
                e.before.set(cx, st);
            }
            None => step.edits.push(cx, old),
        }
    }
}

fn addresses(cx: &mut Scope<'_, '_>, list: &MemberVec<Node>) -> HashSet<usize> {
    (0..list.len(cx)).filter_map(|i| list.get(cx, i).map(address)).collect()
}

/// Переводит узел из состояния `from` в `to`. Чужие правки не трогаются: дети, которых нет ни в
/// одном из состояний, остаются, текст, изменённый сценарием, — тоже.
fn apply_node<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, from: Gc<'s, State>, to: Gc<'s, State>) {
    if let (Some(old), Some(new)) = (&from.text, &to.text) {
        if n.data(cx) == *old && old != new {
            let old: Vec<u16> = old.encode_utf16().collect();
            let new: Vec<u16> = new.encode_utf16().collect();
            let mut d = diff(&old, &new);
            // Суррогатная пара не разрывается: данные узла — строка UTF-8.
            let low = |v: &[u16], i: usize| v.get(i).is_some_and(|u| (0xDC00..0xE000).contains(u));
            let (mut end_old, mut end_new) = (d.start + d.removed.len(), d.start + d.inserted.len());
            if low(&old, d.start) || low(&new, d.start) {
                d.start -= 1;
            }
            if low(&old, end_old) || low(&new, end_new) {
                end_old += 1;
                end_new += 1;
            }
            let data = String::from_utf16_lossy(&new[d.start..end_new]);
            crate::range::char_replace(cx, n, d.start as u32, (end_old - d.start) as u32, &data);
        }
        return;
    }
    let (had, stay) = (addresses(cx, &from.children), addresses(cx, &to.children));
    for i in 0..from.children.len(cx) {
        let Some(c) = from.children.get(cx, i) else { continue };
        if !stay.contains(&address(c)) && c.parent(cx).is_some_and(|p| Gc::ptr_eq(p, n)) {
            let _ = crate::tree::remove(cx, c);
        }
    }
    let mut prev: Option<Gc<'s, Node>> = None;
    for i in 0..to.children.len(cx) {
        let Some(c) = to.children.get(cx, i) else { continue };
        if !had.contains(&address(c)) {
            let at = match prev {
                Some(p) if p.parent(cx).is_some_and(|x| Gc::ptr_eq(x, n)) => p.next_sibling(cx),
                _ => n.first_child(cx),
            };
            let _ = crate::tree::pre_insert(cx, c, n, at);
        }
        prev = Some(c);
    }
}

fn restore_points<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, host: Gc<'s, Node>, p: Option<Gc<'s, Points>>) {
    let Some(p) = p else { return };
    let (Some(a), Some(f)) = (p.anchor.get(cx), p.focus.get(cx)) else { return };
    let valid = |cx: &mut Scope<'s, '_>, (n, o): Pt<'s>| {
        crate::node::is_inclusive_ancestor(cx, host, n) && o <= crate::range::node_len(cx, n)
    };
    // Blink `CorrectedSelectionAfterCommand`: точка вне документа — выделения нет.
    if valid(cx, (a, p.offsets.0)) && valid(cx, (f, p.offsets.1)) {
        crate::selection::set_points(cx, doc, (a, p.offsets.0), (f, p.offsets.1));
    }
}

// ---------- команды ----------

/// Команды `Undo` и `Redo` (Blink `EditorCommand::Execute`, `UndoStep::Unapply`/`Reapply`): без
/// шага выключены (`false`); `beforeinput` — у корня правки шага, отмена его — команда
/// исполнена без правки; затем значение, `input` и прежнее (новое) выделение. Корень, который
/// обработчик сделал неправимым, не меняется (`IsEditable` в `DoUnapply`), но `input` приходит.
pub(crate) fn execute<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, redo: bool) -> bool {
    let Some(root) = top(cx, doc, redo).and_then(|s| s.root.get(cx)) else { return false };
    let input_type = if redo { "historyRedo" } else { "historyUndo" };
    if !text_edit::before_input(cx, root, input_type, None) {
        return true;
    }
    // Слушатель мог изменить стек.
    let (Some(step), Some(stack)) = (top(cx, doc, redo), stack(cx, doc)) else { return true };
    let Some(root) = step.root.get(cx) else { return true };
    let (from, to) = if redo { (&stack.redo, &stack.undo) } else { (&stack.undo, &stack.redo) };
    if let Some(last) = from.len(cx).checked_sub(1) {
        from.remove(cx, last);
    }
    stack.typing.set(cx, false);
    match &step.field {
        Some(f) => {
            let now: Vec<u16> = text_edit::editor_text(cx, root).encode_utf16().collect();
            let value = if redo { f.redone(&now) } else { f.undone(&now) };
            let value = value.filter(|_| text_edit::is_editable(cx, root));
            let (s, e, d) = if redo { f.after } else { f.before };
            if let Some(v) = value {
                text_edit::restore(cx, root, String::from_utf16_lossy(&v), (s, e, d));
                text_edit::input(cx, root, input_type, None);
                text_edit::set_selection(cx, root, s, e, d);
            } else {
                text_edit::input(cx, root, input_type, None);
            }
        }
        None if rich_edit::mode(cx, root).is_none() => rich_edit::input_event(cx, root, input_type, None),
        None => {
            for i in 0..step.edits.len(cx) {
                let Some(edit) = step.edits.get(cx, i) else { continue };
                let states = (edit.node.get(cx), edit.before.get(cx), edit.after.get(cx));
                let (Some(n), Some(before), Some(after)) = states else { continue };
                if redo { apply_node(cx, n, before, after) } else { apply_node(cx, n, after, before) }
            }
            // Созданные правкой узлы: при повторе — их содержимое, если его забрала отмена.
            if redo {
                for i in 0..step.edits.len(cx) {
                    let Some(edit) = step.edits.get(cx, i) else { continue };
                    let (Some(n), None, Some(after)) = (edit.node.get(cx), edit.before.get(cx), edit.after.get(cx)) else {
                        continue;
                    };
                    let now = state_of(cx, n);
                    apply_node(cx, n, now, after);
                }
            }
            rich_edit::input_event(cx, root, input_type, None);
            let p = if redo { step.after.get(cx) } else { step.before.get(cx) };
            restore_points(cx, doc, root, p);
        }
    }
    close_typing(cx, doc);
    to.push(cx, step);
    true
}
