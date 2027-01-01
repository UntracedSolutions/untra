// Авторские права исходных файлов Chromium 157.0.8103.78 (third_party/blink/renderer/core/editing/), дословно:
// selection_adjuster.cc:
//   Copyright (C) 2004, 2005, 2006, 2007, 2008, 2009, 2010 Apple Inc. All rights
//   reserved.
// visible_units_paragraph.cc:
//   Copyright (C) 2004, 2005, 2006, 2007, 2008, 2009 Apple Inc. All rights
//   reserved.
// visible_units.cc:
//   Copyright (C) 2004, 2005, 2006, 2007, 2008, 2009 Apple Inc. All rights
//   reserved.
// text_segments.cc, text_offset_mapping.cc:
//   Copyright 2018 The Chromium Authors (BSD-style, файл LICENSE Chromium)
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
// Перенесено из Chromium 157.0.8103.78: SelectionAdjuster, StartOfWordPositionInternal, StartOfParagraph/EndOfParagraph.

//! Слово и абзац вокруг позиции (Blink `SelectionAdjuster`, `TextSegments`, `TextOffsetMapping`,
//! `StartOfParagraph`/`EndOfParagraph`). Текст абзаца собирается по строчному содержимому блока
//! — через границы текстовых узлов и строчных элементов; границы слов — UAX #29 с отличиями
//! корневых правил ICU (двоеточие слова не соединяет). Словари ICU (тайский, китайский,
//! японский и др.) не используются: долг в `SPEC.md`.

use super::{index_of, keyword};
use crate::node::Node;
use crate::range::{Pt, bp_cmp};
use crate::rich_edit;
use crate::selection::Granularity;
use crate::text_edit;
use icu_properties::props::{ExtendedPictographic, GraphemeClusterBreak as G, WordBreak as W};
use icu_properties::{CodePointMapData, CodePointSetData};
use untra_js::{Gc, Scope};

/// UAX #29: граница графемного кластера перед `chars[i]` (без GB9c).
pub(super) fn grapheme_break(chars: &[char], i: usize) -> bool {
    let map = CodePointMapData::<G>::new();
    let (a, b) = (map.get(chars[i - 1]), map.get(chars[i]));
    let pict = CodePointSetData::new::<ExtendedPictographic>();
    if a == G::CR && b == G::LF {
        return false;
    }
    if [a, b].iter().any(|g| [G::CR, G::LF, G::Control].contains(g)) {
        return true;
    }
    let hangul = (a == G::L && [G::L, G::V, G::LV, G::LVT].contains(&b))
        || ([G::LV, G::V].contains(&a) && [G::V, G::T].contains(&b))
        || ([G::LVT, G::T].contains(&a) && b == G::T);
    if hangul || [G::Extend, G::ZWJ, G::SpacingMark].contains(&b) || a == G::Prepend {
        return false;
    }
    if a == G::ZWJ && pict.contains(chars[i]) {
        let base = chars[..i - 1].iter().rev().find(|c| map.get(**c) != G::Extend);
        return !base.is_some_and(|c| pict.contains(*c));
    }
    if a == G::RegionalIndicator && b == G::RegionalIndicator {
        let run = chars[..i].iter().rev().take_while(|c| map.get(**c) == G::RegionalIndicator).count();
        return run % 2 == 0;
    }
    true
}

/// Границы слов `text` в единицах UTF-16 (с 0 и концом); `hard` — обязательные границы (края
/// строчных таблиц).
fn boundaries(text: &[u16], hard: &[usize]) -> Vec<usize> {
    let mut chars: Vec<(char, usize)> = Vec::with_capacity(text.len());
    let mut off = 0;
    for c in char::decode_utf16(text.iter().copied()) {
        let c = c.unwrap_or('\u{FFFD}');
        chars.push((c, off));
        off += c.len_utf16();
    }
    let mut out = vec![0];
    let mut from = 0;
    for i in 1..=chars.len() {
        let end = i == chars.len();
        if end || hard.contains(&chars[i].1) {
            segment(&chars[from..i], &mut out);
            out.push(if end { text.len() } else { chars[i].1 });
            from = i;
        }
    }
    out.dedup();
    out
}

/// Внутренние границы слов отрезка (UAX #29, WB3–WB999).
fn segment(chars: &[(char, usize)], out: &mut Vec<usize>) {
    let map = CodePointMapData::<W>::new();
    let pictographic = CodePointSetData::new::<ExtendedPictographic>();
    // ICU `word.txt`: двоеточие и его широкие формы — не `MidLetter`.
    let class: Vec<W> = chars
        .iter()
        .map(|(c, _)| if matches!(c, ':' | '\u{FE55}' | '\u{FF1A}') { W::Other } else { map.get(*c) })
        .collect();
    let newline = |w: W| matches!(w, W::CR | W::LF | W::Newline);
    let ignored = |w: W| matches!(w, W::Extend | W::Format | W::ZWJ);
    let letter = |w: W| matches!(w, W::ALetter | W::HebrewLetter);
    let mid_letter = |w: W| matches!(w, W::MidLetter | W::MidNumLet | W::SingleQuote);
    let mid_num = |w: W| matches!(w, W::MidNum | W::MidNumLet | W::SingleQuote);
    // Предыдущий значимый знак перед `i` (WB4: расширители пропускаются до перевода строки).
    let before = |i: usize| (0..i).rev().find(|&j| !ignored(class[j])).filter(|&j| !newline(class[j]));
    let after = |i: usize| (i..class.len()).find(|&j| !ignored(class[j])).filter(|&j| !newline(class[j]));
    let mut regional = 0usize;
    for i in 1..chars.len() {
        let (l, r) = (class[i - 1], class[i]);
        // Число знаков RI подряд до `i` (WB15, WB16).
        match l {
            W::RegionalIndicator => regional += 1,
            w if ignored(w) => {}
            _ => regional = 0,
        }
        let joined = if newline(l) || newline(r) {
            l == W::CR && r == W::LF
        } else if (l == W::ZWJ && pictographic.contains(chars[i].0)) || (l == W::WSegSpace && r == W::WSegSpace) || ignored(r) {
            // WB3c, WB3d, WB4.
            true
        } else if let Some(p) = before(i) {
            let a = class[p];
            let (prev, next) = (before(p).map(|j| class[j]), after(i + 1).map(|j| class[j]));
            (letter(a) && letter(r))
                || (letter(a) && mid_letter(r) && next.is_some_and(letter))
                || (mid_letter(a) && letter(r) && prev.is_some_and(letter))
                || (a == W::HebrewLetter && r == W::SingleQuote)
                || (a == W::HebrewLetter && r == W::DoubleQuote && next == Some(W::HebrewLetter))
                || (a == W::DoubleQuote && r == W::HebrewLetter && prev == Some(W::HebrewLetter))
                || (a == W::Numeric && (r == W::Numeric || letter(r)))
                || (letter(a) && r == W::Numeric)
                || (mid_num(a) && r == W::Numeric && prev == Some(W::Numeric))
                || (a == W::Numeric && mid_num(r) && next == Some(W::Numeric))
                || (a == W::Katakana && r == W::Katakana)
                || (r == W::ExtendNumLet && (letter(a) || matches!(a, W::Numeric | W::Katakana | W::ExtendNumLet)))
                || (a == W::ExtendNumLet && (letter(r) || matches!(r, W::Numeric | W::Katakana)))
                || (a == W::RegionalIndicator && r == W::RegionalIndicator && regional % 2 == 1)
        } else {
            false
        };
        if !joined {
            out.push(chars[i].1);
        }
    }
}

/// Начало слова у смещения `at`; `prev` — на границе слово слева (Blink
/// `StartOfWordPositionInternal`).
fn word_start(b: &[usize], at: usize, len: usize, prev: bool) -> usize {
    if at == 0 || (!prev && at == len) {
        return at;
    }
    b.iter().rev().copied().find(|&x| if prev { x < at } else { x <= at }).unwrap_or(0)
}

/// Конец слова (Blink `EndOfWordPositionInternal`).
fn word_end(b: &[usize], at: usize, len: usize, prev: bool) -> usize {
    if at == len || (prev && at == 0) {
        return at;
    }
    b.iter().copied().find(|&x| if prev { x >= at } else { x > at }).unwrap_or(len)
}

/// Абзац вокруг позиции: отображаемые единицы UTF-16 и их позиции в дереве (у поля — `(поле,
/// смещение в значении)`).
pub(super) struct Par<'s> {
    units: Vec<u16>,
    starts: Vec<Pt<'s>>,
    ends: Vec<Pt<'s>>,
    hard: Vec<usize>,
    /// Сколько единиц до позиции.
    at: usize,
    pos: Pt<'s>,
    /// Начало следующего абзаца; `None` — конец содержимого.
    next: Option<Pt<'s>>,
    /// В ячейке таблицы: перевод абзаца не выделяется.
    cell: bool,
}

impl<'s> Par<'s> {
    fn new(pos: Pt<'s>) -> Par<'s> {
        Par { units: Vec::new(), starts: Vec::new(), ends: Vec::new(), hard: Vec::new(), at: 0, pos, next: None, cell: false }
    }

    fn push(&mut self, u: u16, start: Pt<'s>, end: Pt<'s>) {
        self.units.push(u);
        self.starts.push(start);
        self.ends.push(end);
    }

    fn clear(&mut self) {
        self.units.clear();
        self.starts.clear();
        self.ends.clear();
        self.hard.clear();
    }

    fn start_pt(&self, i: usize) -> Pt<'s> {
        self.starts.get(i).or(self.ends.last()).copied().unwrap_or(self.pos)
    }

    fn end_pt(&self, i: usize) -> Pt<'s> {
        if i == 0 { self.start_pt(0) } else { self.ends[i - 1] }
    }

    /// Blink `ChooseWordSide`: слово слева — в конце содержимого и мягко перенесённой строки.
    fn previous_side(&self, soft_end: bool) -> bool {
        let end = self.at == self.units.len();
        (end && self.next.is_none()) || (soft_end && self.at != 0 && !end)
    }

    fn paragraph_end(&self) -> Pt<'s> {
        let end = self.end_pt(self.units.len());
        if self.cell { end } else { self.next.unwrap_or(end) }
    }

    fn start(&self, g: Granularity, soft_end: bool) -> Pt<'s> {
        match g {
            Granularity::Character => self.pos,
            Granularity::Paragraph => self.start_pt(0),
            Granularity::Word => {
                let b = boundaries(&self.units, &self.hard);
                self.start_pt(word_start(&b, self.at, self.units.len(), self.previous_side(soft_end)))
            }
        }
    }

    /// Конец и его место в абзаце (`None` — перевод абзаца).
    fn end(&self, g: Granularity, soft_end: bool) -> (Pt<'s>, Option<usize>) {
        let len = self.units.len();
        match g {
            Granularity::Character => (self.pos, None),
            Granularity::Word if self.at < len => {
                let b = boundaries(&self.units, &self.hard);
                let i = word_end(&b, self.at, len, self.previous_side(soft_end));
                (self.end_pt(i), Some(i))
            }
            // Позиция — конец абзаца: слово включает перевод абзаца.
            _ => (self.paragraph_end(), None),
        }
    }
}

/// Начало слова или абзаца у позиции (Blink `ComputeStartRespectingGranularity`).
pub(super) fn start_at<'s>(cx: &mut Scope<'s, '_>, field: bool, pos: Pt<'s>, g: Granularity, soft_end: bool) -> Pt<'s> {
    if g == Granularity::Character {
        return pos;
    }
    let par = par_at(cx, field, pos);
    if par.units.is_empty() && par.next.is_none() {
        // Пустая последняя строка — начало от предыдущей позиции.
        let Some(p) = previous(cx, field, pos, &par) else { return pos };
        return par_at(cx, field, p).start(g, false);
    }
    par.start(g, soft_end)
}

/// Конец слова или абзаца у позиции (Blink `ComputeEndRespectingGranularity`).
pub(super) fn end_at<'s>(cx: &mut Scope<'s, '_>, field: bool, pos: Pt<'s>, g: Granularity, soft_end: bool) -> Pt<'s> {
    if g == Granularity::Character {
        return pos;
    }
    par_at(cx, field, pos).end(g, soft_end).0
}

/// Blink `ComputeStartFromEndForExtendForward`: начало слова или абзаца, кончающегося в `end`.
pub(super) fn start_from_end<'s>(cx: &mut Scope<'s, '_>, field: bool, end: Pt<'s>, g: Granularity) -> Pt<'s> {
    if g == Granularity::Character {
        return end;
    }
    let par = par_at(cx, field, end);
    match previous(cx, field, end, &par) {
        Some(p) => start_at(cx, field, p, g, false),
        None => end,
    }
}

/// Слово или абзац вокруг позиции (Blink `ExpandWithGranularity`); `trailing` — с пробелами
/// после (`AdjustSelectionWithTrailingWhitespace`).
pub(super) fn around<'s>(
    cx: &mut Scope<'s, '_>,
    field: bool,
    pos: Pt<'s>,
    g: Granularity,
    soft_end: bool,
    trailing: bool,
) -> (Pt<'s>, Pt<'s>) {
    let start = start_at(cx, field, pos, g, soft_end);
    let par = par_at(cx, field, pos);
    let (mut end, at) = par.end(g, soft_end);
    if trailing && let Some(mut i) = at {
        while par.units.get(i).is_some_and(|&u| matches!(u, 0x20 | 0x09 | 0x0B..=0x0D | 0xA0)) {
            i += 1;
        }
        end = par.end_pt(i);
    }
    (start, end)
}

fn par_at<'s>(cx: &mut Scope<'s, '_>, field: bool, pos: Pt<'s>) -> Par<'s> {
    if field { field_par(cx, pos) } else { doc_par(cx, pos) }
}

/// Абзац значения поля: между `\n`.
fn field_par<'s>(cx: &mut Scope<'s, '_>, pos: Pt<'s>) -> Par<'s> {
    let el = pos.0;
    let mut v: Vec<u16> = text_edit::editor_text(cx, el).encode_utf16().collect();
    // Скрытый текст — одно слово (`TextIteratorBehavior::EmitsSmallXForTextSecurity`).
    if el.is_html_element("input") && crate::forms::input_type(cx, el) == "password" {
        v.fill(u16::from(b'x'));
    }
    let at = (pos.1 as usize).min(v.len());
    let s = v[..at].iter().rposition(|&u| u == 0x0A).map_or(0, |i| i + 1);
    let nl = v[at..].iter().position(|&u| u == 0x0A).map(|i| at + i);
    let mut par = Par::new((el, at as u32));
    for (i, &u) in v.iter().enumerate().take(nl.unwrap_or(v.len())).skip(s) {
        par.push(u, (el, i as u32), (el, i as u32 + 1));
    }
    par.at = at - s;
    par.next = nl.map(|i| (el, i as u32 + 1));
    par
}

/// Позиция перед `pos` (Blink `PreviousPositionOf`); `None` — начало содержимого.
fn previous<'s>(cx: &mut Scope<'s, '_>, field: bool, pos: Pt<'s>, par: &Par<'s>) -> Option<Pt<'s>> {
    if par.at > 0 {
        return Some(par.start_pt(par.at - 1));
    }
    if field {
        return pos.1.checked_sub(1).map(|i| (pos.0, i));
    }
    let host = rich_edit::host(cx, pos.0);
    if pos.0.is_text() {
        let data: Vec<u16> = pos.0.data(cx).encode_utf16().collect();
        // Перевод строки перед позицией — в этом же узле.
        if let Some(i) = (pos.1 as usize).checked_sub(1).filter(|&i| data.get(i) == Some(&0x0A))
            && text_style(cx, pos.0).is_some_and(|w| w.newline)
        {
            return Some((pos.0, i as u32));
        }
    }
    let mut cur = match pos.1.checked_sub(1).filter(|_| !pos.0.is_text()) {
        Some(i) => {
            let mut c = pos.0.first_child(cx);
            for _ in 0..i {
                c = c.and_then(|n| n.next_sibling(cx));
            }
            let c = c?;
            Some(last_inside(cx, c))
        }
        None => before(cx, pos.0),
    };
    while let Some(n) = cur {
        if let Some(h) = host
            && !inclusive_ancestor(cx, h, n)
        {
            return None;
        }
        if n.is_text()
            && let Some(ws) = text_style(cx, n)
        {
            let data: Vec<u16> = n.data(cx).encode_utf16().collect();
            let end = if ws.collapse { data.iter().rposition(|&u| !collapsible(u)).map_or(0, |i| i + 1) } else { data.len() };
            if end > 0 {
                return Some((n, end as u32));
            }
        } else if leaf_element(n) && !hidden(cx, n) {
            let parent = n.parent(cx)?;
            let i = index_of(cx, n);
            return Some((parent, if n.is_html_element("br") { i } else { i + 1 }));
        }
        cur = before(cx, n);
    }
    None
}

/// Предыдущий узел в порядке дерева; в `display: none` и содержимое замещаемых не заходит.
fn before<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    match n.prev_sibling(cx) {
        Some(p) => Some(last_inside(cx, p)),
        None => n.parent(cx),
    }
}

fn last_inside<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Gc<'s, Node> {
    let mut n = n;
    while n.is_element() && !leaf_element(n) && !hidden(cx, n) {
        let Some(c) = n.last_child(cx) else { break };
        n = c;
    }
    n
}

fn inclusive_ancestor<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Node>, n: Gc<'s, Node>) -> bool {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if Gc::ptr_eq(c, a) {
            return true;
        }
        cur = c.parent(cx);
    }
    false
}

// ---------- содержимое блока ----------

fn display<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<String> {
    crate::style::computed_style(cx, el).and_then(|v| keyword(v.style(), "display"))
}

fn hidden<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    display(cx, el).is_none_or(|d| d == "none")
}

/// Не блок: строчное содержимое абзаца (Blink `IsEnclosingBlock` — нет).
fn inline(display: &str) -> bool {
    display.starts_with("inline") || display.starts_with("ruby") || display == "contents"
}

/// Элемент без внутренних позиций каретки (Blink `EditingIgnoresContent`, замещаемые) или `br`.
fn leaf_element(n: Gc<'_, Node>) -> bool {
    const TAGS: &[&str] = &[
        "br", "img", "input", "textarea", "select", "canvas", "video", "audio", "iframe", "object", "embed", "meter",
        "progress",
    ];
    TAGS.iter().any(|t| n.is_html_element(t))
        || n.qual_name().is_some_and(|q| q.ns == html5ever::ns!(svg) && &*q.local == "svg")
}

fn collapsible(u: u16) -> bool {
    matches!(u, 0x20 | 0x09 | 0x0A | 0x0D | 0x0C)
}

/// Обработка пробелов видимого текста.
#[derive(Clone, Copy)]
struct Space {
    collapse: bool,
    /// `\n` — перевод строки.
    newline: bool,
}

/// `None` — у текста нет отображения (родитель скрыт или не элемент).
fn text_style<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, Node>) -> Option<Space> {
    let p = t.parent(cx).filter(|p| p.is_element())?;
    let v = crate::style::computed_style(cx, p)?;
    if keyword(v.style(), "display").is_none_or(|d| d == "none")
        || keyword(v.style(), "visibility").is_some_and(|v| v != "visible")
    {
        return None;
    }
    let c = keyword(v.style(), "white-space-collapse").unwrap_or_default();
    Some(Space {
        collapse: matches!(c.as_str(), "" | "collapse" | "preserve-breaks"),
        newline: matches!(c.as_str(), "preserve" | "preserve-breaks" | "break-spaces"),
    })
}

/// Чем кончился абзац.
#[derive(Clone, Copy)]
enum Tail<'s> {
    /// Узел, с которого начинать поиск следующей позиции.
    Node(Option<Gc<'s, Node>>),
    At(Pt<'s>),
    /// Выход из правимого содержимого.
    Content,
}

struct Walk<'s> {
    par: Par<'s>,
    tail: Option<Tail<'s>>,
}

impl<'s> Walk<'s> {
    /// Граница абзаца в `mark`: абзац с позицией закончен или начинается следующий.
    fn boundary(&mut self, cx: &mut Scope<'s, '_>, mark: Pt<'s>, tail: Tail<'s>) {
        if self.tail.is_some() {
            return;
        }
        if bp_cmp(cx, mark, self.par.pos) >= 0 {
            self.tail = Some(tail);
        } else {
            self.par.clear();
            self.par.at = 0;
        }
    }

    /// Последняя единица — пробел, схлопывающий следующие; начало строки — тоже.
    fn after_space(&self) -> bool {
        self.par.units.last().is_none_or(|&u| u == 0x20)
    }

    fn text(&mut self, cx: &mut Scope<'s, '_>, t: Gc<'s, Node>) {
        let Some(ws) = text_style(cx, t) else { return };
        let pos = self.par.pos;
        let here = Gc::ptr_eq(pos.0, t);
        let all_before = !here && bp_cmp(cx, (t, 0), pos) < 0;
        let data: Vec<u16> = t.data(cx).encode_utf16().collect();
        for (i, &u) in data.iter().enumerate() {
            let off = i as u32;
            if u == 0x0A && ws.newline {
                let rest = data.len() > i + 1;
                let tail = if rest { Tail::At((t, off + 1)) } else { Tail::Node(after(cx, t)) };
                self.boundary(cx, (t, off), tail);
                if self.tail.is_some() {
                    return;
                }
                continue;
            }
            let unit = if ws.collapse && collapsible(u) {
                if self.after_space() {
                    continue;
                }
                0x20
            } else {
                u
            };
            self.par.push(unit, (t, off), (t, off + 1));
            if all_before || (here && off < pos.1) {
                self.par.at = self.par.units.len();
            }
        }
    }
}

/// Следующий узел в порядке дерева без потомков `n`.
fn after<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = n;
    loop {
        if let Some(s) = cur.next_sibling(cx) {
            return Some(s);
        }
        cur = cur.parent(cx)?;
    }
}

/// Строчный элемент меняет правимость: граница абзаца на его краях.
fn edit_edge<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    let inside = rich_edit::mode(cx, n).is_some();
    n.parent(cx).is_some_and(|p| rich_edit::mode(cx, p).is_some() != inside)
}

fn doc_par<'s>(cx: &mut Scope<'s, '_>, pos: Pt<'s>) -> Par<'s> {
    let mut block = pos.0;
    // Внутри `inline-flex`, `inline-grid`, `inline-table` — свой строчный контекст, `inline-block`
    // прозрачен (Chrome 157: двойной щелчок по «in» в `<span>in</span>out`).
    let own = |d: &str| matches!(d, "inline-flex" | "inline-grid" | "inline-table");
    while !block.is_element() || display(cx, block).is_some_and(|d| inline(&d) && !own(&d)) {
        match block.parent(cx) {
            Some(p) if p.is_element() => block = p,
            _ => break,
        }
    }
    let mut w = Walk { par: Par::new(pos), tail: None };
    let mut cur = block.first_child(cx);
    while let Some(n) = cur.filter(|_| w.tail.is_none()) {
        let mut inside = None;
        if n.is_text() {
            w.text(cx, n);
        } else if n.is_element() {
            let d = display(cx, n).unwrap_or_else(|| "none".into());
            if d != "none"
                && let Some(parent) = n.parent(cx)
            {
                let i = index_of(cx, n);
                if n.is_html_element("br") {
                    let next = after(cx, n);
                    w.boundary(cx, (parent, i), Tail::Node(next));
                } else if !inline(&d) {
                    w.boundary(cx, (parent, i), Tail::Node(Some(n)));
                } else if leaf_element(n) {
                    w.par.push(0xFFFC, (parent, i), (parent, i + 1));
                    if bp_cmp(cx, (parent, i), pos) < 0 {
                        w.par.at = w.par.units.len();
                    }
                } else {
                    if edit_edge(cx, n) {
                        let tail = if rich_edit::mode(cx, n).is_some() { Tail::At((parent, i)) } else { Tail::Content };
                        w.boundary(cx, (parent, i), tail);
                    }
                    if d == "inline-table" {
                        w.par.hard.push(w.par.units.len());
                    }
                    inside = n.first_child(cx);
                    if inside.is_none() {
                        leave(cx, &mut w, n);
                    }
                }
            }
        }
        cur = inside;
        let mut up = n;
        while cur.is_none() {
            cur = up.next_sibling(cx);
            if cur.is_none() {
                let Some(p) = up.parent(cx).filter(|&p| !Gc::ptr_eq(p, block)) else { break };
                leave(cx, &mut w, p);
                up = p;
            }
        }
    }
    let mut par = w.par;
    // Пробел в конце строки схлопнут.
    if let (Some(0x20), Some(&(t, _))) = (par.units.last(), par.starts.last())
        && t.is_text()
        && text_style(cx, t).is_some_and(|s| s.collapse)
    {
        par.units.pop();
        par.starts.pop();
        par.ends.pop();
    }
    par.at = par.at.min(par.units.len());
    let host = rich_edit::host(cx, pos.0);
    par.next = match w.tail {
        Some(Tail::At(p)) => Some(p),
        Some(Tail::Content) => None,
        Some(Tail::Node(n)) => next_position(cx, n, host),
        None => {
            let n = after(cx, block);
            next_position(cx, n, host)
        }
    };
    par.cell = in_cell(cx, block);
    par
}

/// Выход из строчного элемента `n`.
fn leave<'s>(cx: &mut Scope<'s, '_>, w: &mut Walk<'s>, n: Gc<'s, Node>) {
    if !n.is_element() {
        return;
    }
    if display(cx, n).is_some_and(|d| d == "inline-table") {
        w.par.hard.push(w.par.units.len());
    }
    if edit_edge(cx, n)
        && let Some(parent) = n.parent(cx)
    {
        let i = index_of(cx, n);
        let tail = if rich_edit::mode(cx, n).is_some() { Tail::Content } else { Tail::At((parent, i + 1)) };
        w.boundary(cx, (parent, i + 1), tail);
    }
}

fn in_cell<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    let mut cur = Some(n);
    while let Some(c) = cur.filter(|c| c.is_element()) {
        if display(cx, c).as_deref() == Some("table-cell") {
            return true;
        }
        cur = c.parent(cx);
    }
    false
}

/// Первая позиция каретки с узла `from` (Blink `NextPositionOf` от конца абзаца): в правимом —
/// не дальше корня правки `host`, снаружи — перед правимым.
fn next_position<'s>(cx: &mut Scope<'s, '_>, from: Option<Gc<'s, Node>>, host: Option<Gc<'s, Node>>) -> Option<Pt<'s>> {
    let mut cur = from;
    while let Some(n) = cur {
        if let Some(h) = host
            && !inclusive_ancestor(cx, h, n)
        {
            return None;
        }
        if n.is_text() {
            if let Some(ws) = text_style(cx, n) {
                let data: Vec<u16> = n.data(cx).encode_utf16().collect();
                let first = if ws.collapse {
                    data.iter().position(|&u| !collapsible(u) || (u == 0x0A && ws.newline))
                } else {
                    (!data.is_empty()).then_some(0)
                };
                if let Some(i) = first {
                    return Some(upstream(cx, n, (n, i as u32)));
                }
            }
        } else if n.is_element() && !hidden(cx, n) {
            let here = (n.parent(cx)?, index_of(cx, n));
            if host.is_none() && rich_edit::mode(cx, n).is_some() {
                return Some(here);
            }
            if leaf_element(n) {
                return Some(upstream(cx, n, here));
            }
            if let Some(c) = n.first_child(cx) {
                cur = Some(c);
                continue;
            }
        }
        cur = after(cx, n);
    }
    None
}

/// Blink `MostBackwardCaretPosition` для конца выделения в начале абзаца: первое содержимое
/// блока — `(блок, 0)`, после `br` — сразу за ним, иначе `pos`.
fn upstream<'s>(cx: &mut Scope<'s, '_>, leaf: Gc<'s, Node>, pos: Pt<'s>) -> Pt<'s> {
    let mut cur = leaf;
    loop {
        let mut prev = cur.prev_sibling(cx);
        while let Some(p) = prev {
            let empty = if p.is_text() {
                text_style(cx, p).is_none_or(|ws| ws.collapse) && p.data(cx).encode_utf16().all(collapsible)
            } else {
                !p.is_element() || hidden(cx, p)
            };
            if !empty {
                return if p.is_html_element("br") { (p.parent(cx).unwrap_or(pos.0), index_of(cx, p) + 1) } else { pos };
            }
            prev = p.prev_sibling(cx);
        }
        let Some(parent) = cur.parent(cx).filter(|p| p.is_element()) else { return pos };
        if display(cx, parent).is_none_or(|d| !inline(&d)) {
            return (parent, 0);
        }
        cur = parent;
    }
}

#[cfg(test)]
mod tests {
    use super::{boundaries, grapheme_break, word_end, word_start};

    fn words(s: &str) -> Vec<String> {
        let u: Vec<u16> = s.encode_utf16().collect();
        boundaries(&u, &[]).windows(2).map(|w| String::from_utf16_lossy(&u[w[0]..w[1]])).collect()
    }

    /// UAX #29 с правилами ICU.
    #[test]
    fn word_boundaries() {
        assert_eq!(words("can't stop  3.14, a_b"), ["can't", " ", "stop", "  ", "3.14", ",", " ", "a_b"]);
        assert_eq!(words("a:b x.y 1,000 1:2"), ["a", ":", "b", " ", "x.y", " ", "1,000", " ", "1", ":", "2"]);
        assert_eq!(words("end. 'q' foo-bar"), ["end", ".", " ", "'", "q", "'", " ", "foo", "-", "bar"]);
        assert_eq!(words("e\u{301}te\u{301} \u{1F468}\u{200D}\u{1F469}!"), ["e\u{301}te\u{301}", " ", "\u{1F468}\u{200D}\u{1F469}", "!"]);
        assert_eq!(words("\u{1F1E9}\u{1F1EA}\u{1F1EB}\u{1F1F7}"), ["\u{1F1E9}\u{1F1EA}", "\u{1F1EB}\u{1F1F7}"]);
        assert_eq!(words("привет, мир"), ["привет", ",", " ", "мир"]);
        assert_eq!(words("カタカナ"), ["カタカナ"]);
        assert_eq!(words(""), Vec::<String>::new());
    }

    #[test]
    fn graphemes() {
        let breaks = |s: &str| {
            let c: Vec<char> = s.chars().collect();
            (1..c.len()).filter(|&i| grapheme_break(&c, i)).collect::<Vec<_>>()
        };
        assert_eq!(breaks("e\u{301}a"), [2]);
        assert_eq!(breaks("a\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}b"), [1, 6]);
        assert_eq!(breaks("\u{1F1F7}\u{1F1FA}\u{1F1EB}\u{1F1F7}"), [2]);
        assert_eq!(breaks("\r\nx"), [2]);
    }

    /// Край строчной таблицы — граница слова.
    #[test]
    fn hard_boundary() {
        let u: Vec<u16> = "abcd".encode_utf16().collect();
        assert_eq!(boundaries(&u, &[2]), [0, 2, 4]);
    }

    /// `StartOfWordPositionInternal`/`EndOfWordPositionInternal`: сторона на границе.
    #[test]
    fn word_sides() {
        let b = [0, 5, 6, 10];
        assert_eq!((word_start(&b, 5, 10, false), word_end(&b, 5, 10, false)), (5, 6));
        assert_eq!((word_start(&b, 5, 10, true), word_end(&b, 5, 10, true)), (0, 5));
        assert_eq!((word_start(&b, 10, 10, false), word_end(&b, 10, 10, false)), (10, 10));
        assert_eq!((word_start(&b, 10, 10, true), word_end(&b, 10, 10, true)), (6, 10));
        assert_eq!((word_start(&b, 0, 10, true), word_end(&b, 0, 10, true)), (0, 0));
        assert_eq!((word_start(&b, 2, 10, false), word_end(&b, 2, 10, false)), (0, 5));
    }
}
