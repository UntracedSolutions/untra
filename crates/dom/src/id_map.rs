// Copyright (C) 2004, 2005, 2006, 2007, 2008, 2009 Apple Inc. All rights
// reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//   * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//   * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//   * Neither the name of Google Inc. nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено: `TreeOrderedMap::Add`, `Remove`, `Get`, `GetElementById` из Chromium 157.0.8103.78
// `third_party/blink/renderer/core/dom/tree_ordered_map.cc`, `tree_scope.cc` (BSD-3).
// Из `element.cc` (LGPL, ADR 010 п. 3) код не перенесён: ведение карты при вставке, снятии и
// смене `id` написано своё, с него сверено только поведение.
//! Карта `id` → первый элемент области дерева (Blink `TreeScope::elements_by_id_`): у документа
//! и теневого корня. У фрагмента и отсоединённого поддерева карты нет — поиск обходом [`walk`].
//!
//! Отличие от Blink: карта строится первым поиском в корне, а не с первым `id`, поэтому
//! разбор и документы, в которых по `id` не ищут (временный документ `innerHTML`, `DOMParser`),
//! за неё не платят. Дальше она ведётся правками: вставка и снятие поддерева, смена `id`.
//! Состоит ли узел в дереве с картой, говорит его признак [`Node::in_id_map`] — корень для
//! этого искать не нужно, и сборка отсоединённого дерева любой глубины ничего не стоит.
//!
//! Тем же обходом карта документа считает имена: сколько его элементов `img`, `form`, `embed`,
//! `object`, `iframe` носят такой `name` (HTML «named access on the Window object» и именованные
//! свойства `Document`). Код свой: `html_document.cc` и `element.cc` Blink — LGPL (ADR 010 п. 3).
#![forbid(unsafe_code)]

use crate::node::{Node, next_in_tree, root_of};
use html5ever::{LocalName, QualName, local_name, ns};
use std::cell::Cell;
use std::collections::HashMap;
use untra_js::{Gc, GcCell, Member, MemberVec, Scope, Trace};

/// Ссылок в одном куске [`Firsts`].
const PER_CHUNK: usize = 32;

/// Кусок ячеек «первый элемент» (`Gc` в контейнерах Rust не хранятся).
#[derive(Trace)]
struct Firsts {
    nodes: [Member<Node>; PER_CHUNK],
}

/// Запись карты (Blink `TreeOrderedMap::MapEntry`).
#[derive(Clone, Copy)]
struct Entry {
    /// Элементов области с этим `id`.
    count: u32,
    /// Ячейка первого из них в порядке дерева; пустая — первый не известен.
    cell: u32,
}

#[derive(Default)]
struct Index {
    entries: HashMap<Box<str>, Entry>,
    /// Ячейки снятых записей.
    free: Vec<u32>,
    /// Ячеек роздано всего.
    cells: u32,
    /// Непустой `name` → элементов [`has_named_tag`] с ним; только у карты документа.
    names: HashMap<Box<str>, u32>,
}

/// Карта корня. Ссылается только на элементы своего дерева: снятый элемент уходит из неё в
/// [`removed`], поэтому карта ничего не удерживает.
#[derive(Trace)]
pub(crate) struct IdMap {
    #[no_trace]
    index: GcCell<Index>,
    firsts: MemberVec<Firsts>,
    /// Корень — документ: имена считаются (элементы теневых деревьев имён окну не дают).
    #[no_trace]
    counts_names: bool,
}

thread_local! {
    /// Посещённые узлы: `[поиском и построением карты, ведением карты при правках]`.
    static STEPS: Cell<[u64; 2]> = const { Cell::new([0; 2]) };
}

/// Узлы, посещённые на потоке поиском по `id` (вместе с построением карты) и ведением карты
/// при вставке и снятии поддеревьев.
pub fn id_steps_for_testing() -> [u64; 2] {
    STEPS.get()
}

fn count_steps(kind: usize, n: u64) {
    let mut s = STEPS.get();
    s[kind] += n;
    STEPS.set(s);
}

fn is_id(name: &QualName) -> bool {
    name.ns == ns!() && name.local == local_name!("id")
}

fn is_name(name: &QualName) -> bool {
    name.ns == ns!() && name.local == local_name!("name")
}

/// Элемент, чей `name` бывает именем свойства окна или документа.
fn has_named_tag(n: &Node) -> bool {
    n.qual_name().is_some_and(|q| {
        q.ns == ns!(html)
            && [local_name!("img"), local_name!("form"), local_name!("iframe"), local_name!("embed"), local_name!("object")]
                .contains(&q.local)
    })
}

/// Непустые `id` и `name` элемента; `name` — только у [`has_named_tag`].
fn keys_of(cx: &mut Scope<'_, '_>, n: &Node) -> (Option<String>, Option<String>) {
    let named = has_named_tag(n);
    n.with_attrs(cx, |a| {
        let value = |local: LocalName| {
            a.iter().find(|x| x.name.ns == ns!() && x.name.local == local).map(|x| x.value.clone()).filter(|v| !v.is_empty())
        };
        (value(local_name!("id")), if named { value(local_name!("name")) } else { None })
    })
}

/// Непустой `id` элемента (пустой в карту не входит, Blink `UpdateId`).
fn id_of(cx: &mut Scope<'_, '_>, n: &Node) -> Option<String> {
    n.with_attrs(cx, |a| a.iter().find(|x| is_id(&x.name)).map(|x| x.value.clone())).filter(|v| !v.is_empty())
}

/// Первый элемент с `id` среди потомков `root` обходом в порядке дерева.
pub(crate) fn walk<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, id: &str) -> Option<Gc<'s, Node>> {
    let mut steps = 0;
    let mut cur = next_in_tree(cx, root, root);
    while let Some(n) = cur {
        steps += 1;
        // Сравнение на месте, без копии значения `id` каждого элемента.
        if n.is_element() && n.with_attrs(cx, |a| a.iter().any(|x| is_id(&x.name) && x.value == id)) {
            break;
        }
        cur = next_in_tree(cx, n, root);
    }
    count_steps(0, steps);
    cur
}

impl IdMap {
    fn first<'s>(&self, cx: &mut Scope<'s, '_>, cell: u32) -> Option<Gc<'s, Node>> {
        let i = cell as usize;
        self.firsts.get(cx, i / PER_CHUNK)?.nodes[i % PER_CHUNK].get(cx)
    }

    fn set_first(&self, cx: &mut Scope<'_, '_>, cell: u32, el: Option<Gc<'_, Node>>) {
        let i = cell as usize;
        while self.firsts.len(cx) <= i / PER_CHUNK {
            let c = Gc::new(cx, Firsts { nodes: std::array::from_fn(|_| Member::empty()) });
            self.firsts.push(cx, c);
        }
        let c = self.firsts.get(cx, i / PER_CHUNK).expect("кусок карты id");
        c.nodes[i % PER_CHUNK].set(cx, el);
    }

    /// Учитывает элемент с `id`; возврат — ячейка записи и новая ли она.
    fn count_in(&self, cx: &mut Scope<'_, '_>, id: String) -> (u32, bool) {
        self.index.with(cx, |ix| {
            if let Some(e) = ix.entries.get_mut(id.as_str()) {
                e.count += 1;
                return (e.cell, false);
            }
            let cell = ix.free.pop().unwrap_or_else(|| {
                ix.cells += 1;
                ix.cells - 1
            });
            ix.entries.insert(id.into_boxed_str(), Entry { count: 1, cell });
            (cell, true)
        })
    }

    /// Blink `TreeOrderedMap::Add`: при повторном `id` первый забывается — где в дереве встал
    /// новый, не известно. `el` — `None`, если вызывающий не держит ссылку на элемент.
    fn add<'s>(&self, cx: &mut Scope<'s, '_>, id: String, el: Option<Gc<'s, Node>>) {
        let (cell, fresh) = self.count_in(cx, id);
        self.set_first(cx, cell, el.filter(|_| fresh));
    }

    fn add_name(&self, cx: &mut Scope<'_, '_>, name: String) {
        if self.counts_names {
            self.index.with(cx, |ix| *ix.names.entry(name.into_boxed_str()).or_insert(0) += 1);
        }
    }

    fn remove_name(&self, cx: &mut Scope<'_, '_>, name: &str) {
        if !self.counts_names {
            return;
        }
        let known = self.index.with(cx, |ix| {
            let Some(n) = ix.names.get_mut(name) else { return false };
            *n -= 1;
            if *n == 0 {
                ix.names.remove(name);
            }
            true
        });
        debug_assert!(known, "снято имя вне счёта: {name}");
    }

    /// Blink `TreeOrderedMap::Remove`.
    fn remove<'s>(&self, cx: &mut Scope<'s, '_>, id: &str, el: Gc<'s, Node>) {
        let known = self.index.with(cx, |ix| {
            let e = ix.entries.get_mut(id)?;
            e.count -= 1;
            let (cell, last) = (e.cell, e.count == 0);
            if last {
                ix.entries.remove(id);
                ix.free.push(cell);
            }
            Some((cell, last))
        });
        debug_assert!(known.is_some(), "снят id вне карты: {id}");
        if let Some((cell, last)) = known
            && (last || self.first(cx, cell).is_some_and(|f| Gc::ptr_eq(f, el)))
        {
            self.set_first(cx, cell, None);
        }
    }
}

/// Карта корня `root`; первый вызов строит её обходом дерева.
fn map_of<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> Gc<'s, IdMap> {
    let rare = root.ensure_rare(cx);
    if let Some(m) = rare.id_map.get(cx) {
        return m;
    }
    let counts_names = root.is_document();
    let map = Gc::new(cx, IdMap { index: GcCell::new(Index::default()), firsts: MemberVec::new(), counts_names });
    rare.id_map.set(cx, Some(map));
    root.in_id_map.set(cx, true);
    let mut steps = 0;
    let mut cur = next_in_tree(cx, root, root);
    while let Some(n) = cur {
        steps += 1;
        if n.is_element() {
            n.in_id_map.set(cx, true);
            let (id, name) = keys_of(cx, &n);
            if let Some(name) = name {
                map.add_name(cx, name);
            }
            if let Some(id) = id {
                // Обход идёт в порядке дерева: первый встреченный и есть первый.
                let (cell, fresh) = map.count_in(cx, id);
                if fresh {
                    map.set_first(cx, cell, Some(n));
                }
            }
        }
        cur = next_in_tree(cx, n, root);
    }
    count_steps(0, steps);
    map
}

/// Карта дерева, в котором состоит `n` (узел с признаком [`Node::in_id_map`]).
fn map_above<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, IdMap>> {
    let map = root_of(cx, n).rare(cx).and_then(|r| r.id_map.get(cx));
    debug_assert!(map.is_some(), "признак карты id без карты у корня");
    map
}

/// Первый элемент с непустым `id` в области корня `root` — документа или теневого корня (Blink
/// `TreeOrderedMap::Get`): нет в карте — `None`; первый забыт — ищется обходом и запоминается.
pub(crate) fn find<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, id: &str) -> Option<Gc<'s, Node>> {
    let map = map_of(cx, root);
    let cell = map.index.with(cx, |ix| ix.entries.get(id).map(|e| e.cell))?;
    if let Some(f) = map.first(cx, cell) {
        debug_assert!(id_of(cx, &f).as_deref() == Some(id), "в карте id чужой элемент: {id}");
        return Some(f);
    }
    let found = walk(cx, root, id);
    debug_assert!(found.is_some(), "id есть в карте, но не в дереве: {id}");
    match found {
        Some(_) => map.set_first(cx, cell, found),
        // Blink: запись без элемента снимается.
        None => map.index.with(cx, |ix| {
            ix.entries.remove(id);
            ix.free.push(cell);
        }),
    }
    found
}

/// Сколько элементов в области корня `root` — документа или теневого корня — носят непустое имя
/// `name`: `[по id, по атрибуту name]`, второе — среди `img`, `form`, `embed`, `object`, `iframe` и
/// только у документа (у теневого корня — 0). Дерево не обходит (кроме
/// построения карты первым вызовом).
pub(crate) fn name_counts<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, name: &str) -> [u32; 2] {
    let map = map_of(cx, root);
    map.index.with(cx, |ix| [ix.entries.get(name).map_or(0, |e| e.count), ix.names.get(name).copied().unwrap_or(0)])
}

/// Поддерево `child` вставлено в `parent` (Blink `Element::InsertedInto`): до любого кода,
/// который может искать по `id`. Вложенные теневые деревья — свои области, в обход не входят.
pub(crate) fn inserted<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    if !child.is_element() || !parent.in_id_map.get(cx) {
        return;
    }
    let mut map = None;
    let mut steps = 0;
    let mut cur = Some(child);
    while let Some(n) = cur {
        steps += 1;
        if n.is_element() {
            n.in_id_map.set(cx, true);
            let (id, name) = keys_of(cx, &n);
            if map.is_none() && (id.is_some() || name.is_some()) {
                map = map_above(cx, parent);
            }
            if let Some(m) = map {
                if let Some(name) = name {
                    m.add_name(cx, name);
                }
                if let Some(id) = id {
                    m.add(cx, id, Some(n));
                }
            }
        }
        cur = next_in_tree(cx, n, child);
    }
    count_steps(1, steps);
}

/// Поддерево `child` снято с `parent` (Blink `Element::RemovedFrom`).
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    if !child.is_element() || !child.in_id_map.get(cx) {
        return;
    }
    let mut map = None;
    let mut steps = 0;
    let mut cur = Some(child);
    while let Some(n) = cur {
        steps += 1;
        if n.is_element() {
            n.in_id_map.set(cx, false);
            let (id, name) = keys_of(cx, &n);
            if map.is_none() && (id.is_some() || name.is_some()) {
                map = map_above(cx, parent);
            }
            if let Some(m) = map {
                if let Some(name) = name {
                    m.remove_name(cx, &name);
                }
                if let Some(id) = id {
                    m.remove(cx, &id, n);
                }
            }
        }
        cur = next_in_tree(cx, n, child);
    }
    count_steps(1, steps);
}

/// Атрибут `name` элемента `el` записан или снят, `old` — прежнее значение (Blink
/// `Element::UpdateId`).
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &QualName, old: Option<&str>) {
    let by_id = is_id(name);
    if !(by_id || (is_name(name) && has_named_tag(&el))) || !el.in_id_map.get(cx) {
        return;
    }
    let old = old.filter(|v| !v.is_empty());
    let (id, attr_name) = keys_of(cx, &el);
    let new = if by_id { id } else { attr_name };
    if old == new.as_deref() {
        return;
    }
    let Some(map) = map_above(cx, el) else { return };
    if !by_id {
        if let Some(old) = old {
            map.remove_name(cx, old);
        }
        if let Some(new) = new {
            map.add_name(cx, new);
        }
        return;
    }
    if let Some(old) = old {
        map.remove(cx, old, el);
    }
    if let Some(new) = new {
        map.add(cx, new, Some(el));
    }
}

/// Разборщик дописал элементу `el` недостающие атрибуты `added` (второй тег `html` или `body`).
pub(crate) fn attrs_added(cx: &mut Scope<'_, '_>, el: &Node, added: &[QualName]) {
    if !added.iter().any(is_id) || !el.in_id_map.get(cx) {
        return;
    }
    if let Some(id) = id_of(cx, el)
        && let Some(p) = el.parent(cx)
        && let Some(map) = map_above(cx, p)
    {
        map.add(cx, id, None);
    }
}
