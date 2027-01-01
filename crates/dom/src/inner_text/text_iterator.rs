// Авторские права исходных файлов Chromium 157.0.8103.78 (third_party/blink/renderer/core/editing/), дословно:
// iterators/text_iterator.cc:
//   Copyright (C) 2004, 2005, 2006, 2007, 2008, 2009, 2010, 2012 Apple Inc. All
//   rights reserved.
//   Copyright (C) 2005 Alexey Proskuryakov.
// visible_units.cc:
//   Copyright (C) 2004, 2005, 2006, 2007, 2008, 2009 Apple Inc. All rights
//   reserved.
// position_iterator.cc:
//   Copyright (C) 2007, 2008 Apple Inc. All rights reserved.
//   (условия те же; в отказе от гарантий — «APPLE INC.» вместо «APPLE COMPUTER, INC.»)
// selection_adjuster.cc:
//   Copyright (C) 2004, 2005, 2006, 2007, 2008, 2009, 2010 Apple Inc. All rights
//   reserved.
// iterators/text_iterator_text_node_handler.cc:
//   Copyright 2017 The Chromium Authors (BSD-style, файл LICENSE Chromium)
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
// 1. Redistributions of source code must retain the above copyright
//    notice, this list of conditions and the following disclaimer.
// 2. Redistributions in binary form must reproduce the above copyright
//    notice, this list of conditions and the following disclaimer in the
//    documentation and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY APPLE COMPUTER, INC. ``AS IS'' AND ANY
// EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
// IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
// PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL APPLE COMPUTER, INC. OR
// CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
// EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
// PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
// PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY
// OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/editing/
//   iterators/text_iterator.cc, iterators/text_iterator_text_node_handler.cc,
//   visible_units.cc (MostBackward/MostForwardCaretPosition, CanonicalPosition),
//   position_iterator.cc, selection_adjuster.cc (SelectionTypeAdjuster).

//! Текст выделения (Blink `DOMSelection::toString` → `PlainText` по `TextIterator` с
//! `ForSelectionToString`, `SkipsUnselectableContent`): видимые концы выделения и обход
//! боксов [`super`] с переводами строк, табуляциями ячеек и схлопнутыми пробелами.
//! Упрощения — в `SPEC.md`, «Selection».

use super::*;
use crate::node::address;
use crate::range::{Pt, bp_cmp, index_of, node_len};
use std::collections::HashMap;
use std::rc::Rc;
use untra_js::Root;

/// Бокс узла и то, что он даёт детям.
struct Info {
    class: Class,
    ctx: Ctx,
    /// Содержимое без раскладки (`content-visibility`, закрытый `details`).
    locked: bool,
    /// Обрезано целиком (Blink `FullyClippedStateStack`).
    clipped: bool,
    /// Правимый без учёта инертности ([`crate::rich_edit::mode_unstyled`]): наследуется по пути.
    editable: bool,
}

impl Info {
    fn bx(&self) -> Option<(Bx, &Style, bool)> {
        match &self.class {
            Class::Box(b, s, oof) => Some((*b, s, *oof)),
            _ => None,
        }
    }
}

/// Символ отображаемого текста и его место в узле (UTF-16).
#[derive(Clone, Copy)]
struct Unit {
    c: char,
    start: u32,
    end: u32,
}

/// Позиция Blink `PositionIterator`: перед ребёнком `after` узла `node` либо конец (`after` нет) узла с
/// детьми, смещение `off` — узла без детей.
#[derive(Clone, Copy)]
struct It<'s> {
    node: Gc<'s, Node>,
    after: Option<Gc<'s, Node>>,
    off: u32,
}

struct View<'s> {
    path: Vec<(Root<Node>, Rc<Info>)>,
    /// Место узла в `path` по адресу (узлы держит `Root`, сборщик их не двигает): перебор пути на каждый запрос
    /// квадратичен по глубине дерева.
    places: HashMap<usize, usize>,
    /// Тексты по порядку дерева внутри `scope`, курсор последнего найденного.
    texts: Vec<(Root<Node>, Rc<Vec<Unit>>)>,
    scope: Option<Gc<'s, Node>>,
    cursor: usize,
}

fn same(a: Gc<'_, Node>, b: Gc<'_, Node>) -> bool {
    Gc::ptr_eq(a, b)
}

fn child_at<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, i: u32) -> Option<Gc<'s, Node>> {
    let mut c = n.first_child(cx);
    for _ in 0..i {
        c = c?.next_sibling(cx);
    }
    c
}

fn inclusive<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> bool {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if same(c, root) {
            return true;
        }
        cur = c.parent(cx);
    }
    false
}

fn next_skipping<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = n;
    loop {
        if let Some(s) = cur.next_sibling(cx) {
            return Some(s);
        }
        cur = cur.parent(cx)?;
    }
}

/// Blink `EditingIgnoresContent`: узел, внутри которого граница диапазона не ставится.
fn ignores_content(n: Gc<'_, Node>) -> bool {
    !n.is_text() && (html_local(&n).is_some_and(leaf_element) || n.is_html_element("hr"))
}

fn before<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Pt<'s>> {
    let p = n.parent(cx)?;
    Some((p, index_of(cx, n)))
}

impl<'s> View<'s> {
    fn new() -> View<'s> {
        View { path: Vec::new(), places: HashMap::new(), texts: Vec::new(), scope: None, cursor: 0 }
    }

    /// Бокс элемента: путь предков последнего запроса переиспользуется.
    fn info(&mut self, cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Rc<Info>> {
        let mut chain = Vec::new();
        let mut cur = el;
        let keep = loop {
            if let Some(i) = self.places.get(&address(cur)) {
                break i + 1;
            }
            chain.push(Root::new(cur));
            match cur.parent(cx) {
                Some(p) if p.is_element() => cur = p,
                Some(p) if p.is_document() => break 0,
                _ => return None,
            }
        };
        if keep < self.path.len() {
            self.path.truncate(keep);
            self.places.retain(|_, i| *i < keep);
        }
        for n in chain.into_iter().rev() {
            let n = n.get(cx);
            let up = self.path.last().map(|(n, i)| (n.get(cx), i.clone()));
            let ctx = up.as_ref().map_or(Ctx { rendered: true, par: Par::Flow, svg: Svg::Html, style: None }, |(_, i)| i.ctx.clone());
            let mut class = classify(cx, n, &ctx, up.is_none());
            let mut locked = false;
            let mut clipped = false;
            if let Some((p, i)) = &up {
                let closed = p.is_html_element("details")
                    && p.attribute(cx, "open").is_none()
                    && !first_summary(cx, *p).is_some_and(|s| same(s, n));
                if i.locked || closed {
                    class = Class::NoBox;
                    locked = true;
                }
                clipped = i.clipped && !matches!(class, Class::Box(_, _, true));
            }
            let editable = match (crate::rich_edit::own_mode(cx, n), &up) {
                (Some(own), _) => own.is_some(),
                (None, Some((_, i))) => i.editable,
                (None, None) => n.parent(cx).is_some_and(|d| crate::small_members::design_mode(cx, d)),
            };
            let sub = child_ctx(n, &class, &ctx);
            if let Class::Box(bx, st, _) = &class {
                locked |= locks(*bx, st);
                let open = |p| matches!(ident(st, p), None | Some(K::Visible));
                if *bx != Bx::Inline && !(open(P::OverflowX) && open(P::OverflowY)) && up.is_some() {
                    clipped |= crate::node_geometry::box_model(cx, n).is_ok_and(|m| {
                        let q = m.content;
                        (q[4] - q[0]).abs() <= 0.0 || (q[5] - q[1]).abs() <= 0.0
                    });
                }
            }
            self.places.insert(address(n), self.path.len());
            self.path.push((Root::new(n), Rc::new(Info { class, ctx: sub, locked, clipped, editable })));
        }
        self.path.last().map(|(_, i)| i.clone())
    }

    /// Правимый ли узел ([`crate::rich_edit::host`] есть), без подъёма до корня на каждый запрос.
    fn editable(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        let el = if n.is_element() { Some(n) } else { n.parent(cx).filter(|p| p.is_element()) };
        match el.and_then(|e| self.info(cx, e)) {
            Some(i) => i.editable && !crate::style::is_inert(cx, n),
            None => crate::rich_edit::host(cx, n).is_some(),
        }
    }

    /// Бокс элемента или текста (у текста — с видом `Inline` и стилем родителя).
    fn layout(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<(Bx, Style, bool)> {
        if n.is_text() {
            let p = n.parent(cx).filter(|p| p.is_element())?;
            let i = self.info(cx, p)?;
            let details = p.is_html_element("details") && p.attribute(cx, "open").is_none();
            let data = n.data(cx);
            let ctx = match assigned_style(cx, n) {
                Some(style) => Ctx { style: Some(style), ..i.ctx.clone() },
                None => i.ctx.clone(),
            };
            if i.locked || details || !text_has_box(&data, &ctx) {
                return None;
            }
            let style = ctx.style.clone()?;
            return Some((Bx::Inline, style, false));
        }
        if !n.is_element() {
            return None;
        }
        self.info(cx, n)?.bx().map(|(b, s, o)| (b, s.clone(), o))
    }

    fn contents(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        n.is_element() && self.info(cx, n).is_some_and(|i| matches!(i.class, Class::Contents(_)))
    }

    /// Отображаемый текст узла: строчный контекст ближайшего блока предка `scope`.
    fn text(&mut self, cx: &mut Scope<'s, '_>, t: Gc<'s, Node>) -> Rc<Vec<Unit>> {
        for k in 0..self.texts.len() {
            let i = (self.cursor + k) % self.texts.len();
            if same(self.texts[i].0.get(cx), t) {
                self.cursor = i;
                return self.texts[i].1.clone();
            }
        }
        if self.scope.is_some_and(|s| inclusive(cx, t, s)) {
            return Rc::default();
        }
        let Some(mut root) = t.parent(cx).filter(|p| p.is_element()) else { return Rc::default() };
        self.collect(cx, &mut root);
        match self.texts.iter().position(|(n, _)| same(n.get(cx), t)) {
            Some(i) => {
                self.cursor = i;
                self.texts[i].1.clone()
            }
            None => Rc::default(),
        }
    }

    /// Тексты блочного контейнера `root` или его предка.
    fn collect(&mut self, cx: &mut Scope<'s, '_>, root: &mut Gc<'s, Node>) {
        let info = loop {
            let Some(i) = self.info(cx, *root) else { return };
            let Some(p) = root.parent(cx).filter(|p| p.is_element()) else { break i };
            if i.bx().is_some_and(|(b, _, _)| b != Bx::Inline) {
                break i;
            }
            *root = p;
        };
        let mut w = Walk {
            target: *root,
            texts: Vec::new(),
            toks: Vec::new(),
            ifc: vec![Ifc::new()],
            first: None,
            past: false,
            done: false,
            src: Some(Vec::new()),
        };
        w.children(cx, *root, &info.ctx, false);
        w.trim();
        self.texts.clear();
        self.cursor = 0;
        self.scope = Some(*root);
        for ((n, kept), s) in w.src.unwrap_or_default().into_iter().zip(w.texts) {
            let n = n.get(cx);
            let tt = text_transform(cx, n);
            let at = offsets(cx, n, tt);
            let units = s
                .chars()
                .zip(kept)
                .map(|(c, j)| {
                    let (start, end) = at.get(j).copied().unwrap_or_default();
                    Unit { c, start, end }
                })
                .collect();
            self.texts.push((Root::new(n), Rc::new(units)));
        }
    }

    fn visible(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        self.layout(cx, n).is_some_and(|(_, s, _)| visible(&s))
    }

    fn selectable(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        let el = if n.is_element() { Some(n) } else { n.parent(cx) };
        el.and_then(|e| computed_style(cx, e))
            .is_some_and(|v| !v.style().is_inert() && v.value("user-select").is_none_or(|u| u != "none"))
    }

    fn height(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        crate::node_geometry::box_model(cx, n).is_ok_and(|m| (m.border[5] - m.border[1]).abs() > 0.0)
    }

    /// Blink `HasRenderedNonAnonymousDescendantsWithHeight`.
    fn inner_height(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        let mut cur = next_in_tree(cx, n, n);
        while let Some(c) = cur {
            let found = match self.layout(cx, c) {
                None => false,
                Some(_) if c.is_text() => !self.text(cx, c).is_empty(),
                Some((Bx::Inline, ..)) => c.is_html_element("br"),
                Some(_) => self.height(cx, c),
            };
            if found {
                return true;
            }
            cur = next_in_tree(cx, c, n);
        }
        false
    }

    /// Blink `EndsOfNodeAreVisuallyDistinctPositions`.
    fn distinct(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        match self.layout(cx, n) {
            None | Some((Bx::Inline, ..)) => false,
            Some((Bx::Atomic, ..)) => {
                !n.is_html_element("table") && !ignores_content(n) && self.height(cx, n) && !self.inner_height(cx, n)
            }
            Some(_) => true,
        }
    }

    fn it(&mut self, cx: &mut Scope<'s, '_>, p: Pt<'s>) -> It<'s> {
        let after = if p.0.is_char_data() { None } else { child_at(cx, p.0, p.1) };
        It { node: p.0, after, off: if p.0.is_char_data() { p.1 } else { 0 } }
    }

    fn pos(&mut self, cx: &mut Scope<'s, '_>, i: It<'s>) -> Pt<'s> {
        if i.node.is_char_data() {
            return (i.node, i.off);
        }
        let at = match i.after {
            Some(c) => index_of(cx, c),
            None => node_len(cx, i.node),
        };
        if ignores_content(i.node)
            && let Some(b) = before(cx, i.node)
        {
            return (b.0, b.1 + i.off);
        }
        (i.node, at)
    }

    /// Конец содержимого узла для обхода назад.
    fn last(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> It<'s> {
        let off = if n.is_char_data() { node_len(cx, n) } else { u32::from(ignores_content(n)) };
        It { node: n, after: None, off }
    }

    fn back(cx: &mut Scope<'s, '_>, i: It<'s>) -> Option<It<'s>> {
        if i.after.is_none() && i.off > 0 {
            return Some(It { off: i.off - 1, ..i });
        }
        let prev = match i.after {
            Some(a) => a.prev_sibling(cx),
            None => i.node.last_child(cx),
        };
        if let Some(p) = prev.filter(|_| !ignores_content(i.node)) {
            return Some(Self::last(cx, p));
        }
        let p = i.node.parent(cx)?;
        Some(It { node: p, after: Some(i.node), off: 0 })
    }

    fn forward(cx: &mut Scope<'s, '_>, i: It<'s>) -> Option<It<'s>> {
        if let Some(a) = i.after {
            return Some(It { node: a, after: a.first_child(cx).filter(|_| !ignores_content(a)), off: 0 });
        }
        let max = if i.node.is_char_data() { node_len(cx, i.node) } else { u32::from(ignores_content(i.node)) };
        if i.off < max {
            return Some(It { off: i.off + 1, ..i });
        }
        let p = i.node.parent(cx)?;
        Some(It { node: p, after: i.node.next_sibling(cx), off: 0 })
    }

    /// Blink `MostBackwardCaretPosition` (`back`) и `MostForwardCaretPosition`.
    fn snap(&mut self, cx: &mut Scope<'s, '_>, p: Pt<'s>, back: bool) -> Pt<'s> {
        let start = p.0;
        let mut boundary = Some(start);
        while let Some(b) = boundary {
            if self.distinct(cx, b) {
                break;
            }
            boundary = b.parent(cx);
        }
        let outer = match boundary {
            Some(b) => b.parent(cx),
            None => None,
        };
        let editable = self.editable(cx, start);
        let mut seen = start;
        let mut cur = self.it(cx, p);
        let mut last = cur;
        loop {
            let n = cur.node;
            if !same(n, seen) {
                if self.editable(cx, n) != editable {
                    break;
                }
                seen = n;
            }
            let at_end = cur.after.is_none() && (!n.is_char_data() || cur.off >= node_len(cx, n));
            if !back && n.is_html_element("body") && at_end {
                break;
            }
            let distinct = self.distinct(cx, n);
            if (distinct && !boundary.is_some_and(|b| same(b, n))) || (!back && outer.is_some_and(|o| same(o, n))) {
                break;
            }
            if self.visible(cx, n) {
                let first = match cur.after {
                    Some(a) => a.prev_sibling(cx).is_none(),
                    None => n.first_child(cx).is_none() && cur.off == 0,
                };
                if n.first_child(cx).is_none() || ignores_content(n) || first {
                    last = cur;
                }
                if back && distinct && first {
                    break;
                }
                if ignores_content(n) || n.is_html_element("table") {
                    if back && at_end && n.parent(cx).is_some() {
                        return before(cx, n).map_or(p, |b| (b.0, b.1 + 1));
                    }
                    if !back && first {
                        return before(cx, n).unwrap_or(p);
                    }
                } else if n.is_text() {
                    let t = self.text(cx, n);
                    if let (Some(a), Some(z)) = (t.first(), t.last()) {
                        if !same(n, start) {
                            return (n, if back { z.end } else { a.start });
                        }
                        let hit = if back {
                            t.iter().any(|u| u.start < cur.off && cur.off <= u.end)
                        } else {
                            t.iter().any(|u| u.start <= cur.off && cur.off < u.end)
                        };
                        if hit {
                            return (n, cur.off);
                        }
                    }
                }
            }
            let next = if back { Self::back(cx, cur) } else { Self::forward(cx, cur) };
            match next.filter(|i| !i.node.is_document()) {
                Some(i) => cur = i,
                None => break,
            }
        }
        self.pos(cx, last)
    }

    /// Blink `IsVisuallyEquivalentCandidate`.
    fn candidate(&mut self, cx: &mut Scope<'s, '_>, p: Pt<'s>) -> bool {
        let (n, off) = p;
        // Позиция перед или после узла без содержимого — в его родителе.
        if n.is_element() {
            let next = child_at(cx, n, off);
            let prev = off.checked_sub(1).and_then(|i| child_at(cx, n, i));
            let br = next.filter(|c| c.is_html_element("br"));
            for c in [br, next, prev].into_iter().flatten() {
                let leaf = ignores_content(c) || c.is_html_element("table");
                let after = prev.is_some_and(|q| same(q, c));
                if leaf && !(after && c.is_html_element("br")) && self.visible(cx, c) && self.selectable(cx, n) {
                    return true;
                }
            }
        }
        let Some((bx, st, _)) = self.layout(cx, n) else { return false };
        if !visible(&st) || !self.selectable(cx, n) {
            return false;
        }
        if n.is_text() {
            return self.text(cx, n).iter().any(|u| u.start == off || u.end == off);
        }
        if n.is_html_element("html") || bx == Bx::Inline || off != 0 {
            return false;
        }
        (n.is_html_element("body") || self.height(cx, n)) && !self.inner_height(cx, n)
    }

    /// Blink `CanonicalPosition`; `None` — видимой позиции нет.
    fn canonical(&mut self, cx: &mut Scope<'s, '_>, p: Pt<'s>) -> Option<Pt<'s>> {
        for back in [true, false] {
            let q = self.snap(cx, p, back);
            if self.candidate(cx, q) {
                return Some(q);
            }
        }
        let host = crate::rich_edit::host(cx, p.0);
        let mut found = [None, None];
        for (slot, back) in found.iter_mut().zip([false, true]) {
            let mut cur = self.it(cx, p);
            while let Some(i) = if back { Self::back(cx, cur) } else { Self::forward(cx, cur) } {
                if i.node.is_document() {
                    break;
                }
                cur = i;
                let q = self.pos(cx, cur);
                if self.candidate(cx, q) {
                    let up = self.snap(cx, q, true);
                    let q = if self.candidate(cx, up) { up } else { q };
                    let h = crate::rich_edit::host(cx, q.0);
                    if h.is_some() == host.is_some() && h.zip(host).is_none_or(|(a, b)| same(a, b)) {
                        *slot = Some(q);
                    }
                    break;
                }
            }
        }
        let [next, prev] = found;
        let (Some(a), Some(b)) = (next, prev) else { return next.or(prev) };
        let home = self.block_of(cx, p.0);
        let mut inside = |v: &mut Self, n: Gc<'s, Node>| inclusive(cx, n, p.0) || v.block_of(cx, n).zip(home).is_some_and(|(x, y)| same(x, y));
        let (near_next, near_prev) = (inside(self, a.0), inside(self, b.0));
        Some(if near_prev && !near_next { b } else { a })
    }

    fn block_of(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
        let mut cur = Some(n);
        while let Some(c) = cur {
            if self.layout(cx, c).is_some_and(|(b, ..)| b != Bx::Inline) {
                return Some(c);
            }
            cur = c.parent(cx);
        }
        None
    }

    /// Видимое выделение: `ComputeVisibleSelection` с `SelectionTypeAdjuster`, `NormalizeRange`.
    fn normalized(&mut self, cx: &mut Scope<'s, '_>, s: Pt<'s>, e: Pt<'s>) -> Option<(Pt<'s>, Pt<'s>)> {
        let (a, b) = (self.canonical(cx, s)?, self.canonical(cx, e)?);
        if bp_cmp(cx, a, b) >= 0 {
            return None;
        }
        let (ua, ub) = (self.snap(cx, a, true), self.snap(cx, b, true));
        if bp_cmp(cx, ua, ub) == 0 {
            return None;
        }
        let (fa, bb) = (self.snap(cx, a, false), self.snap(cx, b, true));
        Some(if bp_cmp(cx, fa, bb) > 0 { (a, b) } else { (fa, bb) })
    }

    fn previous_box(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, want: Bx) -> bool {
        let mut cur = n.prev_sibling(cx);
        while let Some(c) = cur {
            if self.layout(cx, c).is_some_and(|(b, ..)| b == want) {
                return true;
            }
            cur = c.prev_sibling(cx);
        }
        false
    }

    /// Blink `ShouldEmitTabBeforeNode`: ячейка, не первая в таблице.
    fn tab(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        let mut cur = Some(n);
        for kind in [Bx::Cell, Bx::Row, Bx::Section] {
            let Some(c) = cur else { return false };
            if self.layout(cx, c).is_none_or(|(b, ..)| b != kind) {
                return false;
            }
            if self.previous_box(cx, c, kind) {
                return true;
            }
            cur = c.parent(cx);
        }
        false
    }

    /// Blink `ShouldEmitNewlinesBeforeAndAfterNode`.
    fn newlines(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        const BLOCKS: &[&str] = &[
            "blockquote", "dd", "div", "dl", "dt", "h1", "h2", "h3", "h4", "h5", "h6", "hr", "li", "listing", "ol", "p", "pre",
            "tr", "ul",
        ];
        let Some((bx, _, oof)) = self.layout(cx, n) else {
            return !self.contents(cx, n) && html_local(&n).is_some_and(|l| BLOCKS.contains(&l));
        };
        if n.is_html_element("option") || n.is_html_element("optgroup") {
            return false;
        }
        match bx {
            // Строки и секции таблицы — тоже `LayoutBlock`.
            Bx::Block | Bx::Caption | Bx::Row | Bx::Section => !oof && !n.is_html_element("body"),
            _ => false,
        }
    }
}

fn text_transform<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, Node>) -> Option<K> {
    let p = t.parent(cx)?;
    let v = computed_style(cx, p)?;
    ident(v.style(), P::TextTransform).filter(|t| matches!(t, K::Uppercase | K::Lowercase | K::Capitalize))
}

/// Место в узле (UTF-16) каждого символа текста после `text-transform`.
fn offsets<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, Node>, tt: Option<K>) -> Vec<(u32, u32)> {
    let data = t.data(cx);
    let tr = tt.is_some() && turkic(cx, t);
    let mut out = Vec::with_capacity(data.len());
    let mut at = 0;
    let mut prev = ' ';
    for c in data.chars() {
        let end = at + c.len_utf16() as u32;
        let count = tt.map_or(1, |tt| untra_layout::text_transform::transform(c.encode_utf8(&mut [0; 4]), tt, tr, prev).chars().count());
        out.extend(std::iter::repeat_n((at, end), count));
        (at, prev) = (end, c);
    }
    out
}

/// Состояние вывода (Blink `TextIteratorTextState`).
struct Out<'s> {
    text: String,
    last: char,
    emitted: bool,
    last_text: bool,
    start: Pt<'s>,
}

impl<'s> Out<'s> {
    fn push(&mut self, c: char) {
        self.text.push(c);
        self.last = c;
        self.emitted = true;
    }

    /// Blink `RepresentNodeOffsetZero` с `ShouldRepresentNodeOffsetZero`.
    fn zero(&mut self, cx: &mut Scope<'s, '_>, v: &mut View<'s>, n: Gc<'s, Node>) {
        let c = if v.tab(cx, n) {
            '\t'
        } else if v.newlines(cx, n) {
            '\n'
        } else if n.is_html_element("table") && v.layout(cx, n).is_some_and(|(b, ..)| b == Bx::Atomic) {
            ' '
        } else {
            return;
        };
        if self.last == '\n' {
            return;
        }
        if !self.emitted {
            if same(n, self.start.0) {
                return;
            }
            if inclusive(cx, n, self.start.0) {
                if self.start.1 == 0 || !v.visible(cx, n) || !v.height(cx, n) {
                    return;
                }
                // Blink `InSameLine`: перед блоком та же строка — только та же видимая позиция.
                let here = before(cx, n).and_then(|b| v.canonical(cx, b));
                let from = v.canonical(cx, self.start);
                if here.zip(from).is_none_or(|(a, b)| bp_cmp(cx, a, b) == 0) {
                    return;
                }
            }
        }
        self.push(c);
    }

    /// Blink `ExitNode`.
    fn exit(&mut self, cx: &mut Scope<'s, '_>, v: &mut View<'s>, n: Gc<'s, Node>) {
        if !self.emitted {
            return;
        }
        let mut written = false;
        if self.last_text && v.newlines(cx, n) {
            let mut next = next_skipping(cx, n);
            while let Some(x) = next {
                if v.layout(cx, x).is_some() {
                    break;
                }
                next = next_skipping(cx, x);
            }
            if next.is_some() {
                if self.last != '\n' {
                    self.push('\n');
                    written = true;
                }
                if n.is_html_element("p") && v.layout(cx, n).is_some() {
                    self.push('\n');
                    written = true;
                }
            }
        }
        if !written && n.is_html_element("table") && v.layout(cx, n).is_some_and(|(b, ..)| b == Bx::Atomic) {
            self.push(' ');
        }
    }
}

/// Текст выделения от `s` до `e` (Blink `DOMSelection::toString`).
pub(crate) fn selected_text<'s>(cx: &mut Scope<'s, '_>, s: Pt<'s>, e: Pt<'s>) -> String {
    let mut v = View::new();
    // Весь диапазон — одним строчным обходом: от блока общего предка.
    let mut root = s.0;
    while !inclusive(cx, e.0, root) || !root.is_element() {
        let Some(p) = root.parent(cx) else { break };
        root = p;
    }
    if root.is_element() {
        v.collect(cx, &mut root);
    }
    match v.normalized(cx, s, e) {
        Some((s, e)) => plain_text(cx, &mut v, s, e),
        None => String::new(),
    }
}

/// Blink `TextIterator::Advance` до конца.
fn plain_text<'s>(cx: &mut Scope<'s, '_>, v: &mut View<'s>, s: Pt<'s>, e: Pt<'s>) -> String {
    let end_node = if e.0.is_char_data() { None } else { e.1.checked_sub(1).and_then(|i| child_at(cx, e.0, i)) };
    // `PastLastNode`.
    let mut past = if e.0.is_char_data() { None } else { child_at(cx, e.0, e.1) };
    if past.is_none() {
        past = next_skipping(cx, e.0);
    }
    let mut cur = if s.0.is_char_data() {
        Some(s.0)
    } else {
        child_at(cx, s.0, s.1).or(if s.1 == 0 { Some(s.0) } else { next_skipping(cx, s.0) })
    };
    let mut out = Out { text: String::new(), last: '\0', emitted: false, last_text: false, start: s };
    while let Some(n) = cur {
        if past.is_some_and(|p| same(p, n)) {
            break;
        }
        if same(n, e.0) && e.1 == 0 {
            out.zero(cx, v, n);
            break;
        }
        let lay = v.layout(cx, n);
        let locked = n.is_element() && v.info(cx, n).is_none_or(|i| i.locked);
        let clipped = match if n.is_element() { Some(n) } else { n.parent(cx) } {
            Some(p) => v.info(cx, p).is_some_and(|i| i.clipped),
            None => false,
        };
        let mut enter = !locked && (lay.is_some() || v.contents(cx, n));
        if let Some((_, st, _)) = lay.as_ref().filter(|_| !locked && v.selectable(cx, n)) {
            if n.is_text() {
                if !clipped {
                    out.last_text = true;
                    let from = if same(n, s.0) { s.1 } else { 0 };
                    let to = if same(n, e.0) { e.1 } else { u32::MAX };
                    if visible(st) {
                        for u in v.text(cx, n).iter().filter(|u| u.start >= from && u.end <= to) {
                            out.push(u.c);
                        }
                    }
                }
            } else if html_local(&n).is_some_and(|l| {
                matches!(
                    l,
                    "img" | "iframe" | "frame" | "embed" | "object" | "button" | "input" | "select" | "textarea" | "fieldset"
                        | "output" | "legend" | "meter" | "progress"
                )
            }) {
                // `UpdateForReplacedElement`: пустая позиция, последний символ сброшен.
                if !clipped && visible(st) {
                    out.emitted = true;
                    out.last = '\0';
                }
            } else if n.is_html_element("br") {
                out.push('\n');
            } else {
                out.zero(cx, v, n);
            }
        }
        // `ShouldHandleChildren`.
        enter &= !["img", "input", "textarea"].iter().any(|t| n.is_html_element(t));
        if let Some(c) = n.first_child(cx).filter(|_| enter) {
            cur = Some(c);
            continue;
        }
        if let Some(p) = past
            && !same(p, n)
            && inclusive(cx, p, n)
        {
            break;
        }
        let mut at = n;
        cur = loop {
            if let Some(x) = at.next_sibling(cx) {
                break Some(x);
            }
            let Some(p) = at.parent(cx) else { break None };
            if end_node.is_some_and(|x| same(x, at)) || (!same(p, e.0) && inclusive(cx, e.0, p)) {
                break None;
            }
            let had = v.layout(cx, at).is_some();
            let up = v.layout(cx, p);
            at = p;
            let outer = match p.parent(cx) {
                Some(q) => v.layout(cx, q),
                None => None,
            };
            let leaves = matches!(up, Some((Bx::Block | Bx::Caption | Bx::Cell | Bx::Atomic, ..)))
                && outer.is_some_and(|(b, ..)| !matches!(b, Bx::Inline | Bx::Atomic));
            if had || leaves {
                out.exit(cx, v, p);
            }
        };
    }
    out.text
}
