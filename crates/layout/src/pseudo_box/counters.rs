// Copyright 2024 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/:
//   css/counters_attachment_context.cc (`EnterObject`, `LeaveObject`,
//   `MaybeCreateListItemCounter`, `GetCounterValues`, `ProcessCounter`, `CreateCounter`,
//   `RemoveStaleCounters`, `RemoveCounterIfAncestorExists`, `UpdateCounterValue`,
//   `EnterStyleContainmentScope`, `LeaveStyleContainmentScope`,
//   `DetermineCounterTypeAndValue`, `CalculateCounterValue`),
//   build/scripts/core/css/properties/templates/style_builder_functions.tmpl (`counter-*`:
//   сумма `counter-increment` одного имени), html/list_item_ordinal.cc
//   (`IsInReversedOrderedList`).
// `counter_directives.h` и `html_olist_element.cc` Blink — LGPL (ADR 010 п. 3): значение директив
// написано по CSS Lists 3 §4.5, начальное значение `ol` — по HTML §4.4.8, разбор целого — по
// HTML §2.3.4.1.

//! Счётчики CSS (CSS Lists 3 §4) при построении дерева боксов: стек значений по имени в
//! порядке дерева, как `CountersAttachmentContext` Blink. Входят элементы с боксом и
//! псевдоэлементы `::before`/`::after`/`::marker` (их родитель — хозяин).

use std::collections::{HashMap, HashSet};

use untra_css::{PropertyId as P, Value, ValueId as K};
use untra_style::{ComputedStyle, Pseudo, Styles};

use crate::LayoutTree;

const LIST_ITEM: &str = "list-item";

/// Источник счётчика: элемент или псевдоэлемент хозяина (Blink — узел `LayoutObject`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Origin {
    El(u32),
    Pseudo(u32, Pseudo),
}

struct Entry {
    origin: Origin,
    value: i32,
}

/// `CounterDirectives` одного имени.
#[derive(Default, Clone, Copy)]
struct Directives {
    reset: Option<i64>,
    increment: Option<i32>,
    set: Option<i32>,
}

impl Directives {
    /// Значение директив элемента (CSS Lists 3 §4.5): `counter-set` перекрывает, иначе сброс
    /// плюс шаг (насыщение до `i32`).
    fn combined(self) -> i32 {
        if let Some(s) = self.set {
            return s;
        }
        let v = self.reset.unwrap_or(0) + i64::from(self.increment.unwrap_or(0));
        v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    }
}

/// Директивы `counter-reset`, `counter-increment`, `counter-set` по именам в порядке
/// появления (`CounterDirectiveMap`).
fn directives(cs: &ComputedStyle) -> Vec<(String, Directives)> {
    let mut out: Vec<(String, Directives)> = Vec::new();
    for p in [P::CounterReset, P::CounterIncrement, P::CounterSet] {
        let Some(Value::List(_, items)) = cs.get(p) else {
            continue;
        };
        for pair in items.chunks(2) {
            let [Value::CustomIdent(name), Value::Numeric(v, _)] = pair else {
                continue;
            };
            let k = match out.iter().position(|(n, _)| n == name) {
                Some(k) => k,
                None => {
                    out.push((name.clone(), Directives::default()));
                    out.len() - 1
                }
            };
            let d = &mut out[k].1;
            match p {
                P::CounterReset => d.reset = Some(*v as i64),
                P::CounterIncrement => {
                    d.increment = Some(d.increment.unwrap_or(0).saturating_add(*v as i32));
                }
                _ => d.set = Some(*v as i32),
            }
        }
    }
    out
}

const INCREMENT: u8 = 1;
const RESET: u8 = 2;
const SET: u8 = 4;

/// `CalculateCounterValue`.
fn calculate(ty: u8, value: i32, current: i32) -> i32 {
    if ty & (RESET | SET) != 0 {
        return value;
    }
    current.checked_add(value).unwrap_or(current)
}

/// `ComputedStyle::ContainsStyle` (`EffectiveContainment`): `contain: style | strict | content`,
/// `container-type` с размером, `content-visibility` не `visible`.
pub(crate) fn contains_style(cs: &ComputedStyle) -> bool {
    let has = |p: P, ks: &[K]| match cs.get(p) {
        Some(Value::Ident(k)) => ks.contains(k),
        Some(Value::List(_, l)) => l
            .iter()
            .any(|v| matches!(v, Value::Ident(k) if ks.contains(k))),
        _ => false,
    };
    has(P::Contain, &[K::Style, K::Strict, K::Content])
        || has(P::ContainerType, &[K::Size, K::InlineSize])
        || has(P::ContentVisibility, &[K::Auto, K::Hidden])
}

/// Разбор целого со знаком (HTML §2.3.4.1, «rules for parsing integers»).
pub(crate) fn parse_html_integer(s: &str) -> Option<i32> {
    let s = s.trim_start_matches([' ', '\t', '\n', '\x0C', '\r']);
    let (neg, rest) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let v: i64 = rest[..digits].parse().ok()?;
    let v = if neg { -v } else { v };
    i32::try_from(v).ok()
}

#[derive(Default)]
pub(crate) struct Counters {
    table: HashMap<String, Vec<Option<Entry>>>,
    /// Элементы `display: contents` (их пропускает `LayoutParentElement`).
    pub contents: HashSet<u32>,
}

/// HTML-элемент `idx` с именем из `names`.
fn html_is<T: LayoutTree>(tree: &T, idx: u32, names: &[&str]) -> bool {
    tree.is_html_element(idx) && names.contains(&tree.local_name(idx))
}

fn is_list<T: LayoutTree>(tree: &T, idx: u32) -> bool {
    html_is(tree, idx, &["ol", "ul", "menu", "dir"])
}

impl Counters {
    /// `LayoutTreeBuilderTraversal::ParentElement`.
    fn parent<T: LayoutTree>(tree: &T, o: Origin) -> Option<u32> {
        match o {
            Origin::El(e) => tree.parent(e),
            Origin::Pseudo(h, _) => Some(h),
        }
    }

    /// `LayoutTreeBuilderTraversal::LayoutParentElement`.
    fn layout_parent<T: LayoutTree>(&self, tree: &T, o: Origin) -> Option<u32> {
        let mut p = Self::parent(tree, o)?;
        while self.contents.contains(&p) {
            p = tree.parent(p)?;
        }
        Some(p)
    }

    /// `IsAncestorOf`.
    fn is_ancestor<T: LayoutTree>(tree: &T, ancestor: u32, descendant: Origin) -> bool {
        let mut p = Self::parent(tree, descendant);
        while let Some(e) = p {
            if e == ancestor {
                return true;
            }
            p = tree.parent(e);
        }
        false
    }

    /// `EnterObject`; `list` — объект элемента со своим `display: list-item` (`ListItemOrdinal`).
    pub fn enter<T: LayoutTree>(
        &mut self,
        tree: &T,
        styles: &mut Styles,
        o: Origin,
        cs: &ComputedStyle,
        list: bool,
    ) {
        let ds = directives(cs);
        for (name, d) in &ds {
            let ty = if d.increment.is_some() { INCREMENT } else { 0 }
                | if d.reset.is_some() { RESET } else { 0 }
                | if d.set.is_some() { SET } else { 0 };
            self.process(tree, o, name, ty, d.combined());
        }
        if let Origin::El(e) = o
            && Self::generates_list_item(tree, e)
            && !ds.iter().any(|(n, _)| n == LIST_ITEM)
        {
            self.list_item(tree, styles, e, list);
        }
        if contains_style(cs) {
            for stack in self.table.values_mut() {
                stack.push(None);
            }
        }
    }

    /// `LeaveObject`.
    pub fn leave<T: LayoutTree>(&mut self, tree: &T, o: Origin, cs: &ComputedStyle) {
        if contains_style(cs) {
            for stack in self.table.values_mut() {
                while matches!(stack.last(), Some(Some(_))) {
                    stack.pop();
                }
                if matches!(stack.last(), Some(None)) {
                    stack.pop();
                }
            }
        }
        let ds = directives(cs);
        for (name, d) in &ds {
            if d.reset.is_some() {
                self.remove_if_ancestor_exists(tree, o, name);
            }
        }
        if let Origin::El(e) = o
            && Self::generates_list_item(tree, e)
            && !ds.iter().any(|(n, _)| n == LIST_ITEM)
        {
            self.remove_if_ancestor_exists(tree, o, LIST_ITEM);
        }
    }

    /// `ElementGeneratesListItemCounter`.
    fn generates_list_item<T: LayoutTree>(tree: &T, e: u32) -> bool {
        html_is(tree, e, &["ol", "ul", "li", "menu", "dir"])
    }

    /// `MaybeCreateListItemCounter` (признак `CSSListCounterAccounting` выключен: у `ol` —
    /// начальное значение минус шаг).
    fn list_item<T: LayoutTree>(&mut self, tree: &T, styles: &mut Styles, e: u32, list: bool) {
        let o = Origin::El(e);
        self.remove_stale(tree, o, LIST_ITEM);
        if list {
            if html_is(tree, e, &["li"])
                && let Some(v) = tree.attribute(e, "value").and_then(parse_html_integer)
            {
                self.create(tree, o, LIST_ITEM, v);
                return;
            }
            let v = if Self::in_reversed_list(tree, e) {
                -1
            } else {
                1
            };
            self.update(o, LIST_ITEM, INCREMENT, v);
            return;
        }
        if html_is(tree, e, &["ol"]) {
            let reversed = tree.attribute(e, "reversed").is_some();
            let v =
                i64::from(Self::initial_counter(tree, styles, e, reversed)) + if reversed { 1 } else { -1 };
            self.create(
                tree,
                o,
                LIST_ITEM,
                v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            );
            return;
        }
        if html_is(tree, e, &["ul", "menu", "dir"]) {
            self.create(tree, o, LIST_ITEM, 0);
        }
    }

    /// `ListItemOrdinal::IsInReversedOrderedList`: ближайший список-предок — `ol reversed`.
    fn in_reversed_list<T: LayoutTree>(tree: &T, e: u32) -> bool {
        let mut p = tree.parent(e);
        while let Some(a) = p {
            if is_list(tree, a) {
                return html_is(tree, a, &["ol"]) && tree.attribute(a, "reversed").is_some();
            }
            p = tree.parent(a);
        }
        false
    }

    /// Начальное значение `ol` (HTML §4.4.8, Blink `InitialCounterForReversedOrderedList` →
    /// `ListItemOrdinal::NextListItem`): `start` или, у `reversed`, число боксов `list-item`
    /// любого тега внутри списка; вложенные списки и поддеревья `display: none` пропускаются.
    fn initial_counter<T: LayoutTree>(
        tree: &T,
        styles: &mut Styles,
        ol: u32,
        reversed: bool,
    ) -> i32 {
        if let Some(s) = tree.attribute(ol, "start").and_then(parse_html_integer) {
            return s;
        }
        if !reversed {
            return 1;
        }
        let mut n = 0;
        let mut stack: Vec<u32> = vec![ol];
        while let Some(e) = stack.pop() {
            for c in tree.children(e) {
                let crate::Child::Element(c) = c else {
                    continue;
                };
                let style = styles.resolve(tree, c);
                if matches!(
                    style.get(P::Display),
                    Some(Value::Ident(K::None))
                ) {
                    continue;
                }
                if super::list_item(&style).is_some() {
                    n += 1;
                }
                if !is_list(tree, c) {
                    stack.push(c);
                }
            }
        }
        n
    }

    /// `GetCounterValues`: значения от внутреннего к внешнему; `only_last` — только внутреннее.
    pub fn values<T: LayoutTree>(
        &mut self,
        tree: &T,
        o: Origin,
        name: &str,
        only_last: bool,
    ) -> Vec<i32> {
        self.remove_stale(tree, o, name);
        let mut out = Vec::new();
        if let Some(stack) = self.table.get(name) {
            for e in stack.iter().rev().flatten() {
                out.push(e.value);
                if only_last {
                    break;
                }
            }
        }
        if out.is_empty() {
            out.push(0);
        }
        out
    }

    /// `ProcessCounter`.
    fn process<T: LayoutTree>(&mut self, tree: &T, o: Origin, name: &str, ty: u8, value: i32) {
        self.remove_stale(tree, o, name);
        if ty & RESET != 0 {
            self.create(tree, o, name, value);
            return;
        }
        self.update(o, name, ty, value);
    }

    /// `CreateCounter`.
    fn create<T: LayoutTree>(&mut self, tree: &T, o: Origin, name: &str, value: i32) {
        let entry = Some(Entry { origin: o, value });
        let Some(stack) = self.table.get(name) else {
            self.table.insert(name.to_string(), vec![entry]);
            return;
        };
        // Снимается внутренний счётчик того же элемента или предыдущего соседа.
        let pop = matches!(stack.last(), Some(Some(last))
            if self.layout_parent(tree, last.origin) == self.layout_parent(tree, o));
        if let Some(stack) = self.table.get_mut(name) {
            if pop {
                stack.pop();
            }
            stack.push(entry);
        }
    }

    /// `RemoveStaleCounters`.
    fn remove_stale<T: LayoutTree>(&mut self, tree: &T, o: Origin, name: &str) {
        loop {
            let Some(stack) = self.table.get(name) else {
                return;
            };
            let Some(Some(last)) = stack.last() else {
                return;
            };
            match self.layout_parent(tree, last.origin) {
                Some(p) if !Self::is_ancestor(tree, p, o) => {}
                _ => return,
            }
            if let Some(stack) = self.table.get_mut(name) {
                stack.pop();
            }
        }
    }

    /// `RemoveCounterIfAncestorExists`.
    fn remove_if_ancestor_exists<T: LayoutTree>(&mut self, tree: &T, o: Origin, name: &str) {
        let Some(stack) = self.table.get(name) else {
            return;
        };
        if stack.len() < 2 {
            return;
        }
        let (Some(Some(last)), Some(Some(prev))) = (stack.last(), stack.get(stack.len() - 2))
        else {
            return;
        };
        if last.origin != o {
            return;
        }
        // Псевдоэлемент предком не бывает.
        let prev = prev.origin;
        let pop = matches!(prev, Origin::El(p) if Self::is_ancestor(tree, p, o))
            || self.layout_parent(tree, prev).is_some_and(|p| {
                Self::is_ancestor(tree, p, o) && Some(p) != self.layout_parent(tree, o)
            });
        if pop && let Some(stack) = self.table.get_mut(name) {
            stack.pop();
        }
    }

    /// `UpdateCounterValue`.
    fn update(&mut self, o: Origin, name: &str, ty: u8, value: i32) {
        let default = calculate(ty, value, 0);
        let entry = Entry {
            origin: o,
            value: default,
        };
        match self.table.get_mut(name) {
            None => {
                self.table.insert(name.to_string(), vec![Some(entry)]);
            }
            Some(stack) => match stack.last_mut() {
                Some(Some(cur)) => cur.value = calculate(ty, value, cur.value),
                // Пусто или граница сдерживания: `CreateCounter` без снятия соседа.
                _ => stack.push(Some(entry)),
            },
        }
    }
}
