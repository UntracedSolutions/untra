// Copyright 2016 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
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
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/layout/inline/:
//   inline_items_builder.cc (сбор элементов, схлопывание пробелов),
//   line_breaker.cc (разрыв строк), inline_box_state.cc (метрики строки),
//   inline_layout_algorithm.cc, logical_line_builder.cc, line_utils.cc
//   (размещение, `text-align`, статическое место вынесенных).

//! Строчный контекст форматирования (CSS Inline 3, CSS Text 3): корень — блочный контейнер со
//! строчными детьми, для Taffy — лист. Элементы собираются как в Blink `InlineItemsBuilder`, строки
//! рвутся жадно по возможностям разрыва, высота строки — от `line-height` боксов (корень —
//! «strut»), выравнивание — `text-align`. Упрощения — в `SPEC.md`, «Остаток».

mod ruby;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ruby::Columns;
use selectors::context::QuirksMode;
use taffy::{
    AlignItems, AvailableSpace, AxisStaticEdge, AxisStaticPosition, Baselines, BlockContext,
    BlockFormattingContext, BoxSizing, Clear, CollapsibleMarginSet, CompactLength, ContentSlot,
    CoreStyle, Dimension, Direction, Display, FloatDirection, Layout, LayoutInput, LayoutOutput,
    LayoutPartialTree, Line, MaybeMath, MaybeResolve, NodeId, OofCandidate, OofCandidates,
    OofPositioningArea, Overflow, Point, Position, Rect, RequestedAxis, ResolveOrZero, RunMode,
    Size, SizingMode, Style,
};
use untra_css::{PropertyId as CssProperty, Unit, Value, ValueId as K};
use untra_style::ComputedStyle;

use crate::boxes::{BoxTree, Kind, Level, TextSrc};
use crate::calc::resolve;
use crate::convert::{self, Align, LineHeight, WhiteSpace};
use crate::form::Edge;
use crate::script_run::keep_all_keeps;
use crate::text::{self, TabStop, TextIndent};
use crate::{FontMetrics, LayoutTree, LayoutUnit, PhysicalOffset, PhysicalRect, PhysicalSize};

mod falling;

use falling::{LineBreaker, Measured, Place, Placed, Runs};

const LF: char = '\n';
const ZWSP: char = '\u{200B}';
const ZWNJ: char = '\u{200C}';
/// Мягкий перенос (SHY, UAX #14 BA): без разрыва не занимает места, при разрыве после него
/// в строке — дефис.
const SHY: char = '\u{00AD}';
const ORC: char = '\u{FFFC}';
const ZERO: LayoutUnit = LayoutUnit::ZERO;

/// Длина с границы Taffy (`boxes::snap_output`), уже кратная 1/64: `LayoutUnit(float)`.
fn unit(v: f32) -> LayoutUnit {
    LayoutUnit::from_f32(v)
}

/// Тип элемента (Blink `InlineItem::InlineItemType`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ty {
    Text,
    Control,
    Open,
    Close,
    Atomic,
    Float,
    Oof,
    /// Колонка ruby (Blink `kOpenRubyColumn`, `kRubyLinePlaceholder` перед аннотацией,
    /// `kCloseRubyColumn`): база — между `ColOpen` и `Annot`, аннотация — от `Annot` до
    /// `ColClose`.
    ColOpen,
    Annot,
    ColClose,
    /// Анонимный блок с блочными детьми строчного бокса (Blink `kBlockInInline`).
    Block,
}

/// Схлопывание пробела в конце элемента (Blink `InlineItem::CollapseType`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum End {
    NotCollapsible,
    Collapsible,
    Collapsed,
    /// Элемент не участвует в схлопывании (`kOpaqueToCollapsing`).
    Opaque,
}

/// Разрыв внутри слова при переполнении строки (Blink `break_anywhere_if_overflow_`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Emergency {
    No,
    /// `overflow-wrap: break-word`: при раскладке, но не для min-content.
    Layout,
    /// `overflow-wrap: anywhere`, `word-break: break-word`: и для min-content.
    Always,
}

impl Emergency {
    fn of(cs: &ComputedStyle) -> Emergency {
        let ident = |id| match cs.get(id) {
            Some(Value::Ident(k)) => Some(*k),
            _ => None,
        };
        match (
            ident(CssProperty::WordBreak),
            ident(CssProperty::OverflowWrap),
        ) {
            (Some(K::BreakWord), _) | (_, Some(K::Anywhere)) => Emergency::Always,
            (_, Some(K::BreakWord)) => Emergency::Layout,
            _ => Emergency::No,
        }
    }

    fn usable(self, min: bool) -> bool {
        match self {
            Emergency::No => false,
            Emergency::Layout => !min,
            Emergency::Always => true,
        }
    }
}

/// `word-break: break-all`: разрыв между буквами, как между идеограммами (Blink
/// `LineBreakType::kBreakAll`).
fn break_all(cs: &ComputedStyle) -> bool {
    matches!(
        cs.get(CssProperty::WordBreak),
        Some(Value::Ident(K::BreakAll))
    )
}

/// `word-break: keep-all` (Blink `LineBreakType::kKeepAll`).
fn keep_all(cs: &ComputedStyle) -> bool {
    matches!(
        cs.get(CssProperty::WordBreak),
        Some(Value::Ident(K::KeepAll))
    )
}

/// Ширина дефиса у последнего значимого отрезка (закрывающие теги пропускаются, как в `shape`).
fn trailing_hyphen(p: &[Piece]) -> LayoutUnit {
    p.iter()
        .rev()
        .find(|q| q.kind != P::Close)
        .map_or(ZERO, |q| q.hyphen)
}

/// Мягкий перенос включён: не `hyphens: none` (Blink `LineBreaker::EnableSoftHyphen`).
fn soft_hyphens(cs: &ComputedStyle) -> bool {
    !matches!(
        cs.get(CssProperty::Hyphens),
        Some(Value::Ident(K::None))
    )
}

/// Граница графем между `a` и `b` (упрощённо: не перед комбинирующими знаками, селекторами
/// варианта, модификаторами эмодзи и не вокруг ZWJ).
fn grapheme_boundary(a: char, b: char) -> bool {
    !(a == '\u{200D}'
        || matches!(b as u32,
            0x200D
            | 0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0x1F3FB..=0x1F3FF
            | 0xE0100..=0xE01EF))
}

/// Свойства пробелов стиля элемента.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Flags {
    wrap: bool,
    collapse: WhiteSpace,
}

impl Flags {
    const OPAQUE: Flags = Flags {
        wrap: true,
        collapse: WhiteSpace::Collapse,
    };

    fn of(cs: &ComputedStyle) -> Flags {
        Flags {
            wrap: convert::wraps(cs),
            collapse: convert::white_space_collapse(cs),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Item {
    ty: Ty,
    start: usize,
    end: usize,
    node: usize,
    end_collapse: End,
    /// Схлопнутый конечный пробел содержал перевод строки (`IsEndCollapsibleNewline`).
    newline: bool,
    /// Возможность разрыва, добавленная сборщиком (`IsGeneratedForLineBreak`).
    generated: bool,
    flags: Flags,
}

/// Сборщик текста и элементов строчного контекста (Blink `InlineItemsBuilder`).
#[derive(Default)]
struct Builder {
    text: Vec<char>,
    items: Vec<Item>,
    /// Открыта колонка ruby.
    in_column: bool,
}

/// `Character::IsCollapsibleSpace`.
fn is_collapsible_space(c: char) -> bool {
    matches!(c, ' ' | '\n' | '\t' | '\r')
}

/// `ShouldRemoveNewline`: перевод строки рядом с ZWSP удаляется (преобразование по ширине
/// Восточной Азии в Blink выключено).
fn should_remove_newline(before: &[char], after: &[char]) -> bool {
    before.last() == Some(&ZWSP) || after.first() == Some(&ZWSP)
}

/// `IsControlItemCharacter`.
fn is_control_item_char(c: char) -> bool {
    matches!(c, '\n' | '\t' | ZWNJ | '\r' | '\x0C')
}

impl Builder {
    fn push(&mut self, ty: Ty, start: usize, end: usize, node: usize, flags: Flags) -> usize {
        self.items.push(Item {
            ty,
            start,
            end,
            node,
            end_collapse: End::NotCollapsible,
            newline: false,
            generated: false,
            flags,
        });
        self.items.len() - 1
    }

    fn text_item(&mut self, ty: Ty, s: &[char], node: usize, flags: Flags) -> usize {
        let start = self.text.len();
        self.text.extend_from_slice(s);
        self.push(ty, start, self.text.len(), node, flags)
    }

    /// `AppendOpaque` без символа: открывающий и закрывающий тег, плавающий, вынесенный, пустой
    /// текст.
    fn opaque(&mut self, ty: Ty, node: usize) {
        let t = self.text.len();
        let k = self.push(ty, t, t, node, Flags::OPAQUE);
        self.items[k].end_collapse = End::Opaque;
    }

    /// `AppendBreakOpportunity`: ZWSP, прозрачный для схлопывания.
    fn break_opportunity(&mut self, node: usize, flags: Flags, generated: bool) {
        let k = self.text_item(Ty::Control, &[ZWSP], node, flags);
        self.items[k].end_collapse = End::Opaque;
        self.items[k].generated = generated;
    }

    fn last_to_collapse_with(&self) -> Option<usize> {
        self.items
            .iter()
            .rposition(|i| i.end_collapse != End::Opaque)
    }

    fn shift_after(&mut self, k: usize, grow: bool) {
        for it in &mut self.items[k + 1..] {
            if grow {
                it.start += 1;
                it.end += 1;
            } else {
                it.start -= 1;
                it.end -= 1;
            }
        }
    }

    /// `RemoveTrailingCollapsibleSpace`: у управляющего элемента (перевод строки) — без действия.
    fn remove_trailing_space(&mut self, k: usize) {
        if self.items[k].ty != Ty::Text {
            return;
        }
        let e = self.items[k].end - 1;
        self.text.remove(e);
        self.items[k].end = e;
        self.items[k].end_collapse = End::Collapsed;
        self.shift_after(k, false);
    }

    fn remove_trailing_space_if_exists(&mut self) {
        if let Some(k) = self.last_to_collapse_with()
            && self.items[k].end_collapse == End::Collapsible
        {
            self.remove_trailing_space(k);
        }
    }

    /// `RestoreTrailingCollapsibleSpaceIfRemoved`.
    fn restore(&mut self) {
        if let Some(k) = self.last_to_collapse_with()
            && self.items[k].end_collapse == End::Collapsed
        {
            let e = self.items[k].end;
            self.text.insert(e, ' ');
            self.items[k].end = e + 1;
            self.items[k].end_collapse = End::Collapsible;
            self.shift_after(k, true);
        }
    }

    /// `AppendForcedBreak`: следующие пробелы схлопываются.
    fn forced_break(&mut self, node: usize, flags: Flags) {
        let k = self.text_item(Ty::Control, &[LF], node, flags);
        self.items[k].end_collapse = End::Collapsible;
    }

    fn forced_break_collapse(&mut self, node: usize, flags: Flags) {
        self.remove_trailing_space_if_exists();
        self.forced_break(node, flags);
    }

    /// `wrap` — переносит ли строки родитель бокса: сам бокс своим `white-space` на разрывы рядом
    /// с ним не влияет (Blink `CanBreakAfterAtomicInline`: `auto_wrap_` — от родителя).
    fn atomic(&mut self, node: usize, wrap: bool) {
        self.restore();
        self.text_item(Ty::Atomic, &[ORC], node, Flags { wrap, ..Flags::OPAQUE });
    }

    /// `AppendBlockInInline`: блок закрывает строку — пробелы перед ним и после него
    /// схлопываются.
    fn block(&mut self, node: usize, flags: Flags) {
        self.remove_trailing_space_if_exists();
        let k = self.text_item(Ty::Block, &[ORC], node, flags);
        self.items[k].end_collapse = End::Collapsible;
    }

    /// `AppendText`.
    fn append_text(&mut self, s: &[char], node: usize, flags: Flags, is_br: bool) {
        if s.is_empty() {
            self.opaque(Ty::Text, node);
            return;
        }
        self.restore();
        if flags.collapse.preserves_spaces() {
            self.preserve_whitespace(s, node, flags);
        } else if flags.collapse.preserves_breaks() {
            self.preserve_newline(s, node, flags);
        } else {
            self.collapse_whitespace(s, node, flags, is_br);
        }
    }

    /// `AppendCollapseWhitespace`.
    fn collapse_whitespace(&mut self, s: &[char], node: usize, flags: Flags, is_br: bool) {
        let len = s.len();
        let mut i = 0;
        let mut end_collapse = End::NotCollapsible;
        let mut run_newline = false;
        let start_offset;
        if is_collapsible_space(s[0]) {
            while i < len && is_collapsible_space(s[i]) {
                run_newline |= s[i] == LF;
                i += 1;
            }
            if run_newline && len == 1 && is_br {
                self.forced_break_collapse(node, flags);
                return;
            }
            let mut insert = false;
            if let Some(k) = self.last_to_collapse_with() {
                let it = self.items[k];
                if it.end_collapse == End::NotCollapsible {
                    insert = true;
                } else if (run_newline || it.newline)
                    && it.ty == Ty::Text
                    && should_remove_newline(&self.text[..it.end - 1], &s[i..])
                {
                    self.remove_trailing_space(k);
                    run_newline = false;
                } else if !it.flags.wrap
                    && flags.wrap
                    && !(it.ty == Ty::Control && self.text[it.start] == LF)
                {
                    self.break_opportunity(node, flags, true);
                }
            }
            if run_newline && should_remove_newline(&self.text, &s[i..]) {
                insert = false;
                run_newline = false;
            }
            start_offset = self.text.len();
            if insert {
                self.text.push(' ');
            }
            if i == len {
                end_collapse = End::Collapsible;
            }
        } else {
            if let Some(k) = self.last_to_collapse_with() {
                let it = self.items[k];
                if it.end_collapse == End::Collapsible
                    && it.newline
                    && should_remove_newline(&self.text[..it.end - 1], s)
                {
                    self.remove_trailing_space(k);
                }
            }
            start_offset = self.text.len();
        }
        while i < len {
            let start = i;
            while i < len && !is_collapsible_space(s[i]) {
                i += 1;
            }
            self.text.extend_from_slice(&s[start..i]);
            if i == len {
                end_collapse = End::NotCollapsible;
                break;
            }
            run_newline = false;
            while i < len && is_collapsible_space(s[i]) {
                run_newline |= s[i] == LF;
                i += 1;
            }
            if run_newline && should_remove_newline(&self.text, &s[i..]) {
                end_collapse = End::NotCollapsible;
                run_newline = false;
            } else {
                self.text.push(' ');
                end_collapse = End::Collapsible;
            }
        }
        if self.text.len() == start_offset {
            self.opaque(Ty::Text, node);
            return;
        }
        let k = self.push(Ty::Text, start_offset, self.text.len(), node, flags);
        self.items[k].end_collapse = end_collapse;
        self.items[k].newline = end_collapse == End::Collapsible && run_newline;
    }

    /// `InsertBreakOpportunityAfterLeadingPreservedSpaces`: после сохранённых пробелов в начале
    /// строки — возможность разрыва.
    fn leading_preserved_spaces(
        &mut self,
        s: &[char],
        node: usize,
        flags: Flags,
        start: &mut usize,
    ) {
        let i = *start;
        let at_line_start = if i > 0 {
            s[i - 1] == LF
        } else {
            self.text.last().is_none_or(|&c| c == LF)
        };
        if !flags.wrap || i >= s.len() || s[i] != ' ' || !at_line_start {
            return;
        }
        let mut e = i + 1;
        while e < s.len() && s[e] == ' ' {
            e += 1;
        }
        self.text_item(Ty::Text, &s[i..e], node, flags);
        self.break_opportunity(node, flags, true);
        *start = e;
    }

    /// `AppendPreserveWhitespace`.
    fn preserve_whitespace(&mut self, s: &[char], node: usize, flags: Flags) {
        let len = s.len();
        let mut start = 0;
        self.leading_preserved_spaces(s, node, flags, &mut start);
        let find = |from: usize| {
            (from..len)
                .find(|&j| is_control_item_char(s[j]))
                .unwrap_or(len)
        };
        let mut control = find(start);
        while start < len {
            if control != start {
                self.text_item(Ty::Text, &s[start..control], node, flags);
                if control >= len {
                    break;
                }
                start = control;
            }
            match s[start] {
                LF => {
                    self.forced_break(node, flags);
                    start += 1;
                    self.leading_preserved_spaces(s, node, flags, &mut start);
                }
                '\t' => {
                    let mut e = start + 1;
                    while e < len && s[e] == '\t' {
                        e += 1;
                    }
                    self.text_item(Ty::Control, &s[start..e], node, flags);
                    start = e;
                }
                ZWNJ => {
                    control = find(start + 1);
                    continue;
                }
                c => {
                    self.text_item(Ty::Control, &[c], node, flags);
                    start += 1;
                }
            }
            if start >= len {
                break;
            }
            control = find(start);
        }
    }

    /// `AppendPreserveNewline`.
    fn preserve_newline(&mut self, s: &[char], node: usize, flags: Flags) {
        let mut start = 0;
        while start < s.len() {
            if s[start] == LF {
                self.forced_break_collapse(node, flags);
                start += 1;
                continue;
            }
            let end = (start + 1..s.len())
                .find(|&j| s[j] == LF)
                .unwrap_or(s.len());
            self.collapse_whitespace(&s[start..end], node, flags, false);
            start = end;
        }
    }
}

/// Закрывающая пунктуация (UAX #14 CL, CP, EX, IS и подобные): перед ней разрыва нет.
const CLOSE: &str = ")]}!?,.:;、。，．）」』】〕〉》！？：；ー々・〟";
/// Открывающая (OP): после неё разрыва нет.
const OPEN: &str = "([{（「『【〔〈《〝";

/// Диапазон знаков ASCII, оба края включены.
type AsciiRange = (u8, u8);

/// Правила разрыва между видимыми знаками ASCII (Blink `FillAscii`,
/// text_break_iterator.cc): диапазоны знака слева и знака справа, можно ли рвать; позднее правило
/// отменяет раннее.
const ASCII_RULES: &[(AsciiRange, AsciiRange, bool)] = {
    const ALL: AsciiRange = (b'!', 0x7F);
    const fn one(c: u8) -> AsciiRange {
        (c, c)
    }
    &[
        (ALL, ALL, false),
        (ALL, one(b'('), true),
        (ALL, one(b'<'), true),
        (ALL, one(b'['), true),
        (ALL, one(b'{'), true),
        (one(b'-'), ALL, true),
        (one(b'?'), ALL, true),
        (one(b'-'), one(b'$'), false),
        (ALL, one(b'!'), false),
        (one(b'?'), one(b'"'), false),
        (one(b'?'), one(b'\''), false),
        (ALL, one(b')'), false),
        (ALL, one(b','), false),
        (ALL, one(b'.'), false),
        (ALL, one(b'/'), false),
        // `-` перед цифрой — ещё и по знаку до него, [`can_break`].
        (one(b'-'), (b'0', b'9'), false),
        (ALL, one(b':'), false),
        (ALL, one(b';'), false),
        (ALL, one(b'?'), false),
        (ALL, one(b']'), false),
        (ALL, one(b'}'), false),
        (one(b'$'), ALL, false),
        (one(b'\''), ALL, false),
        (one(b'('), ALL, false),
        (one(b'/'), ALL, false),
        ((b'0', b'9'), ALL, false),
        (one(b'<'), ALL, false),
        (one(b'@'), ALL, false),
        ((b'A', b'Z'), ALL, false),
        (one(b'['), ALL, false),
        ((b'^', b'`'), ALL, false),
        ((b'a', b'z'), ALL, false),
        (one(b'{'), ALL, false),
        (one(0x7F), ALL, false),
    ]
};

/// [`ASCII_RULES`], развёрнутые в таблицу: строка — знак слева, бит — знак справа.
static ASCII_BREAKS: [u128; 128] = {
    let mut table = [0; 128];
    let mut k = 0;
    while k < ASCII_RULES.len() {
        let ((a0, a1), (b0, b1), allow) = ASCII_RULES[k];
        let mut a = a0;
        while a <= a1 {
            let mut b = b0;
            while b <= b1 {
                if allow {
                    table[a as usize] |= 1 << b;
                } else {
                    table[a as usize] &= !(1 << b);
                }
                b += 1;
            }
            a += 1;
        }
        k += 1;
    }
    table
};

/// Неразрывные (GL, WJ).
fn is_glue(c: char) -> bool {
    matches!(c, '\u{00A0}' | '\u{202F}' | '\u{2060}' | '\u{FEFF}')
}

/// Идеограммы, кана, хангыль, полноширинные формы: разрыв возможен с обеих сторон.
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x11FF | 0x2E80..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7FF
        | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
}

/// Дополнительная возможность разрыва `word-break: break-all` перед `text[t]`: буквы и цифры
/// ведут себя как идеограммы (разрыв между ними), кроме мест, где UAX #14 запрещает разрыв.
fn can_break_all(text: &[char], t: usize) -> bool {
    let (a, b) = (text[t - 1], text[t]);
    a.is_alphanumeric()
        && b.is_alphanumeric()
        && !is_glue(a)
        && !is_glue(b)
        && grapheme_boundary(a, b)
}

/// Возможность разрыва перед `text[t]`: между знаками ASCII — таблица Blink, у остальных —
/// упрощённый UAX #14 (`SPEC.md`).
fn can_break(text: &[char], t: usize, break_spaces: bool) -> bool {
    let (a, b) = (text[t - 1], text[t]);
    if let ('!'..='\u{7F}', '!'..='\u{7F}') = (a, b) {
        // Минус перед числом от него не отрывается, дефис — отрывается (`ABCD-1234`).
        if a == '-' && b.is_ascii_digit() {
            return t >= 2 && text[t - 2].is_ascii_alphanumeric();
        }
        return ASCII_BREAKS[a as usize] >> (b as u32) & 1 == 1;
    }
    if matches!(b, LF | '\r') {
        return false;
    }
    if b == ' ' {
        return break_spaces && a == ' ';
    }
    if b == ZWSP {
        return false;
    }
    if a == ZWSP {
        return true;
    }
    if CLOSE.contains(b) || OPEN.contains(a) {
        return false;
    }
    if a == SHY {
        return true;
    }
    if a == ' ' || a == '\t' {
        return true;
    }
    if is_glue(a) || is_glue(b) {
        return false;
    }
    if a == ORC || b == ORC {
        return true;
    }
    if a == '-' {
        return t >= 2 && text[t - 2].is_alphanumeric() && b.is_alphabetic();
    }
    if matches!(a, '\u{2010}' | '\u{2013}') {
        return true;
    }
    if a == '/' {
        return b.is_alphanumeric() && !b.is_numeric();
    }
    is_cjk(a) || is_cjk(b)
}

/// Правила разрыва внутри элемента с данным стилем.
#[derive(Clone, Copy)]
struct BreakRules {
    flags: Flags,
    /// `word-break: break-all`.
    all: bool,
    /// `word-break: keep-all`.
    keep: bool,
    /// `hyphens: none`.
    shy_off: bool,
}

impl BreakRules {
    fn new(flags: Flags, cs: &ComputedStyle) -> BreakRules {
        BreakRules {
            flags,
            all: break_all(cs),
            keep: keep_all(cs),
            shy_off: !soft_hyphens(cs),
        }
    }

    /// Возможность разрыва перед `text[t]`.
    fn allow(&self, text: &[char], t: usize) -> bool {
        self.flags.wrap
            && (can_break(text, t, self.flags.collapse == WhiteSpace::BreakSpaces)
                && !(text[t - 1] == SHY && self.shy_off)
                || self.all && can_break_all(text, t))
            && !(self.keep && keep_all_keeps(text, t))
    }
}

/// Отрезок строки для разрыва.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum P {
    Word,
    Space,
    Tab,
    Forced,
    /// CR, FF: разрывом строк не учитываются (`ShouldIgnore`).
    Control,
    Zwsp,
    Open,
    Close,
    Atomic,
    Float,
    Oof,
    /// Колонка ruby (Blink `kOpenRubyColumn`): неделима, ширина — шире из базы и аннотации.
    ColOpen,
    /// Начало аннотации колонки; от него до `ColClose` отрезки вне строки базы.
    Annot,
    ColClose,
    /// Блок внутри строчного бокса: один на своей строке.
    Block,
}

/// Высота бокса в строке: метрики шрифта и половины интерлиньяжа над и под базовой линией.
#[derive(Clone, Copy, Debug, Default)]
struct Metrics {
    font: FontMetrics,
    ascent: LayoutUnit,
    descent: LayoutUnit,
}

/// Верхняя половина интерлиньяжа — пол до целого пикселя раскладки (Blink
/// `CalculateLeadingSpace`, line_utils.cc; `LayoutZoomFactor` — `zoom`), в CSS px.
pub(crate) fn half_leading(line_height: LayoutUnit, font: FontMetrics, zoom: f32) -> LayoutUnit {
    let px = |u: LayoutUnit| LayoutUnit::from_f32_round(u.to_f32() * zoom);
    let half = (px(line_height) - (px(font.ascent) + px(font.descent))) / 2;
    LayoutUnit::from_f32_round(half.floor() as f32 / zoom)
}

/// Знаки стоят прямо в вертикальной типографике (Blink `ComputeFontOrientation`: `vertical-rl` и
/// `vertical-lr` с `text-orientation: upright`; `sideways-*` — горизонтальная типографика).
fn upright_text(cs: &ComputedStyle) -> bool {
    matches!(
        cs.get(CssProperty::WritingMode),
        Some(Value::Ident(K::VerticalRl | K::VerticalLr))
    ) && matches!(
        cs.get(CssProperty::TextOrientation),
        Some(Value::Ident(K::Upright))
    )
}

/// `vertical-align` строчного или атомарного бокса (Blink `EVerticalAlign`). Сдвиги, которые от
/// строки не зависят (`sub`, `super`, длина, процент), вычислены заранее
/// (`InlineLayoutStateStack::ApplyBaselineShift`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Va {
    #[default]
    Baseline,
    /// Сдвиг базовой линии вниз.
    Shift(LayoutUnit),
    /// `middle` и `-webkit-baseline-middle`: половина высоты x шрифта родителя (у второго — 0).
    Middle(LayoutUnit),
    TextTop,
    TextBottom,
    Top,
    Bottom,
}

/// Высота над и под базовой линией (Blink `FontHeight`); `None` — пустая.
type Height = Option<(LayoutUnit, LayoutUnit)>;

/// `FontHeight::Unite`.
fn unite_height(a: Height, b: Height) -> Height {
    match (a, b) {
        (Some(a), Some(b)) => Some((a.0.max(b.0), a.1.max(b.1))),
        (a, None) => a,
        (None, b) => b,
    }
}

/// `FontHeight::Move`: сдвиг вниз на `d`.
fn move_height(h: Height, d: LayoutUnit) -> Height {
    h.map(|(a, b)| (a - d, b + d))
}

/// Бокс, выравнивание которого ждёт размеров предка (Blink `PendingPositions`).
struct Pending {
    start: usize,
    end: usize,
    metrics: Height,
    va: Va,
}

/// Бокс в стеке строки (Blink `InlineBoxState`).
struct LineState {
    metrics: Height,
    /// Метрики уже включают метрики текста бокса (Blink `text_metrics` не пуст).
    text: bool,
    own: Metrics,
    va: Va,
    /// Первый слот бокса в строке.
    start: usize,
    pending: Vec<Pending>,
}

/// Вертикальное выравнивание строки (Blink `InlineLayoutStateStack`): у слотов строки (боксов,
/// продолженных с прошлой строки, и отрезков) — сдвиг от базовой линии строки.
struct LineStack {
    st: Vec<LineState>,
    shift: Vec<LayoutUnit>,
    /// В слоте есть элемент строки (Blink `LogicalLineItem`): бокс без них не сдвигается.
    items: Vec<bool>,
}

impl LineStack {
    /// `EnsureTextMetrics` верхнего бокса.
    fn ensure_text(&mut self) {
        let b = self.st.last_mut().expect("в стеке строки есть корень");
        if !b.text {
            b.text = true;
            b.metrics = unite_height(b.metrics, Some((b.own.ascent, b.own.descent)));
        }
    }

    /// Отрицание Blink `InlineBoxState::HasMetrics` верхнего бокса.
    fn top_lacks_metrics(&self) -> bool {
        let b = self.st.last().expect("в стеке строки есть корень");
        b.metrics.is_none() && b.pending.is_empty()
    }

    fn push(&mut self, own: Metrics, va: Va, start: usize, text: bool) {
        self.st.push(LineState {
            metrics: text.then_some((own.ascent, own.descent)),
            text,
            own,
            va,
            start,
            pending: Vec::new(),
        });
    }

    fn move_slots(&mut self, start: usize, end: usize, d: LayoutUnit) {
        for s in &mut self.shift[start..end] {
            *s += d;
        }
    }

    /// `EndBoxState`: бокс `i` закрыт до слота `end`.
    fn end_box(&mut self, i: usize, end: usize) {
        let pending = self.apply_baseline_shift(i, end);
        if i > 0 && !pending {
            let m = self.st[i].metrics;
            self.st[i - 1].metrics = unite_height(self.st[i - 1].metrics, m);
        }
    }

    /// `ApplyBaselineShift`; `true` — выравнивание отложено до предка.
    fn apply_baseline_shift(&mut self, i: usize, end: usize) -> bool {
        let mut pending = std::mem::take(&mut self.st[i].pending);
        if !pending.is_empty() {
            let font = self.st[i].own.font;
            let mut top_bottom = false;
            for c in &mut pending {
                // В режиме quirks метрики пусты, если нет содержимого.
                let m = c.metrics.unwrap_or((ZERO, ZERO));
                c.metrics = Some(m);
                let d = match c.va {
                    // `TextTop()` родителя — минус высота его шрифта над базовой линией.
                    Va::TextTop => m.0 - font.ascent,
                    Va::TextBottom => font.descent - m.1,
                    _ => {
                        top_bottom = true;
                        continue;
                    }
                };
                c.metrics = move_height(c.metrics, d);
                self.st[i].metrics = unite_height(self.st[i].metrics, c.metrics);
                self.move_slots(c.start, c.end, d);
            }
            // `top` и `bottom` — после остальных: равняются по итоговым метрикам
            // (`MetricsForTopAndBottomAlign`).
            if top_bottom {
                let metrics = self.st[i].metrics.unwrap_or((ZERO, ZERO));
                let mut max = metrics;
                for c in &pending {
                    let (a, b) = c.metrics.unwrap_or((ZERO, ZERO));
                    if a + b > max.0 + max.1 {
                        match c.va {
                            Va::Top => max = (metrics.0, a + b - metrics.0),
                            Va::Bottom => max = (a + b - metrics.1, metrics.1),
                            _ => {}
                        }
                    }
                }
                for c in &mut pending {
                    let (a, b) = c.metrics.unwrap_or((ZERO, ZERO));
                    let d = match c.va {
                        Va::Top => a - max.0,
                        Va::Bottom => max.1 - b,
                        _ => continue,
                    };
                    c.metrics = move_height(c.metrics, d);
                    self.st[i].metrics = unite_height(self.st[i].metrics, c.metrics);
                    self.move_slots(c.start, c.end, d);
                }
            }
        }

        let LineState {
            va, start, metrics, ..
        } = self.st[i];
        // У корня (бокса строки) `vertical-align` не действует; бокс без элементов строки не
        // сдвигается.
        if va == Va::Baseline || i == 0 || !self.items[start..end].contains(&true) {
            return false;
        }
        let d = match va {
            Va::Shift(d) => d,
            Va::Middle(half_x) => {
                let (a, b) = metrics.unwrap_or((ZERO, ZERO));
                (a - b) / 2 - half_x
            }
            Va::TextTop | Va::TextBottom | Va::Top | Va::Bottom => {
                // `top` и `bottom` — до ближайшего предка с `top` или `bottom` или до строки,
                // остальные — до родителя.
                let j = if matches!(va, Va::Top | Va::Bottom) {
                    (1..i)
                        .rev()
                        .find(|&j| matches!(self.st[j].va, Va::Top | Va::Bottom))
                        .unwrap_or(0)
                } else {
                    i - 1
                };
                self.st[j].pending.push(Pending {
                    start,
                    end,
                    metrics,
                    va,
                });
                return true;
            }
            Va::Baseline => unreachable!(),
        };
        self.st[i].metrics = move_height(metrics, d);
        self.move_slots(start, end, d);
        false
    }
}

/// Отрезок `pc` в слоте `slot` стека строки; `edge` — у тега есть поля, рамки или отступы,
/// `atomic` — подъём и спуск атомарного бокса. Возвращает, делает ли отрезок строку непустой.
fn stack_piece(
    ls: &mut LineStack,
    pc: &Piece,
    slot: usize,
    edge: bool,
    atomic: Option<(LayoutUnit, LayoutUnit)>,
    removed: bool,
    quirks: bool,
) -> bool {
    match pc.kind {
        P::Open => {
            ls.items[slot] = edge;
            ls.push(pc.metrics, pc.va, slot, !quirks || edge);
            edge
        }
        P::Close => {
            if quirks && edge {
                ls.ensure_text();
            }
            let top = ls.st.len() - 1;
            ls.end_box(top, slot + 1);
            ls.st.pop();
            edge
        }
        P::Atomic => {
            ls.items[slot] = true;
            let (ascent, descent) = atomic.expect("атомарный бокс размещён");
            let own = Metrics {
                ascent,
                descent,
                ..pc.metrics
            };
            ls.push(own, pc.va, slot, true);
            let top = ls.st.len() - 1;
            ls.end_box(top, slot + 1);
            ls.st.pop();
            true
        }
        P::Space if removed => false,
        P::Word | P::Space | P::Tab | P::Forced => {
            ls.items[slot] = true;
            // Blink `PlaceControlItem`: управляющий отрезок даёт метрики текста, только если у
            // бокса их ещё нет; текст и пробел — безусловно.
            if quirks && (!matches!(pc.kind, P::Forced | P::Tab) || ls.top_lacks_metrics()) {
                ls.ensure_text();
            }
            if pc.used.is_some() {
                let b = ls.st.last_mut().expect("в стеке строки есть корень");
                b.metrics = unite_height(b.metrics, pc.used);
            }
            true
        }
        P::Zwsp => !pc.generated,
        P::Float | P::Oof => {
            ls.items[slot] = true;
            false
        }
        P::ColOpen => {
            ls.items[slot] = true;
            true
        }
        P::Control | P::Annot | P::ColClose | P::Block => false,
    }
}

#[derive(Clone, Copy, Debug)]
struct Piece {
    kind: P,
    node: usize,
    start: usize,
    /// Конец отрезка в тексте контекста (у текстовых — после последнего символа).
    end: usize,
    /// Перед отрезком можно разорвать строку.
    brk: bool,
    /// Разрыв перед отрезком внутри слова — только если строка иначе переполнена
    /// (`overflow-wrap`, `word-break: break-word`).
    emergency: Emergency,
    generated: bool,
    flags: Flags,
    /// Ширина текста (с отрицательными интервалами — и меньше нуля: до нуля обрезается текстовый
    /// элемент строки целиком); у табуляции — ширина пробела.
    text_w: LayoutUnit,
    /// `letter-spacing` или `word-spacing` меньше нуля: знаки бывают шириной меньше нуля.
    tight: bool,
    /// Шаг табуляции.
    tab: Option<TabStop>,
    /// Ширина дефиса, который рисуется, если строка рвётся после мягкого переноса в конце
    /// отрезка (`Hyphen` Blink); иначе ноль.
    hyphen: LayoutUnit,
    metrics: Metrics,
    /// Подъём и спуск с полуведущим по всем шрифтам текста при `line-height: normal` (Blink
    /// `AccumulateUsedFonts`); `None` — не учитывается.
    used: Height,
    /// `vertical-align` строчного или атомарного бокса.
    va: Va,
}

impl Piece {
    fn collapsible_space(&self) -> bool {
        self.kind == P::Space && !self.flags.collapse.preserves_spaces()
    }

    /// Пробел или табуляция в конце строки не занимают места: схлопываются или висят.
    fn soft(&self) -> bool {
        match self.kind {
            P::Space => {
                self.collapsible_space()
                    || (self.flags.wrap && self.flags.collapse != WhiteSpace::BreakSpaces)
            }
            P::Tab => self.flags.wrap && self.flags.collapse != WhiteSpace::BreakSpaces,
            _ => false,
        }
    }

    fn content(&self) -> bool {
        matches!(self.kind, P::Word | P::Atomic | P::Tab | P::ColOpen)
            || (self.kind == P::Space && !self.collapsible_space())
    }
}

/// Отрезок текста в строке — текстовый элемент строки одним замером (как в `shape`): подряд
/// идущие слова и пробелы узла без схлопнутых и висячих; табуляция, управляющие символы и
/// растянутые `justify` пробелы его разрывают. Координаты — от рамки корня строчного контекста.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Run {
    /// Диапазон символов в обработанном тексте узла ([`NodeRuns::text`]).
    pub start: u32,
    pub end: u32,
    pub x: LayoutUnit,
    pub baseline: LayoutUnit,
    pub width: LayoutUnit,
}

/// Где под отрезком текста линии `text-decoration` и боксы, которые их определяют (Blink
/// `InlinePaintContext`). Расстояния — от начала отрезка и его базовой линии: сдвиги строки
/// (ячейки таблиц, колонки) их не меняют.
#[derive(Clone, Debug)]
pub(crate) struct LineBoxes {
    /// Начало отрезка ([`Run::start`]).
    pub start: u32,
    /// Края линии: фрагмент текста Blink включает растянутые пробелы, а отрезок — нет.
    pub edges: (LayoutUnit, LayoutUnit),
    /// Фрагмент продолжается соседним отрезком слева и справа.
    pub joined: [bool; 2],
    /// Начало строки и её базовая линия.
    pub root: (LayoutUnit, LayoutUnit),
    /// Открытые строчные боксы со своими линиями: бокс, край содержимого, базовая линия.
    pub boxes: Vec<(usize, LayoutUnit, LayoutUnit)>,
}

/// Прерывает ли знак линию под собой при `text-decoration-skip-ink: auto` (Blink
/// `CanTextDecorationSkipInk`, character.cc:145).
pub(crate) fn can_skip_ink(c: char) -> bool {
    !matches!(c, '/' | '\\' | '_')
        && !ruby::is_cjk_ideograph_or_symbol(c)
        && !matches!(u32::from(c), 0x1100..=0x11ff | 0x3130..=0x318f | 0xa960..=0xa97f | 0xac00..=0xd7ff | 0x10080..=0x100ff)
}

/// Фрагмент текста, который продолжает следующий элемент строки того же узла.
#[derive(Clone, Copy)]
struct OpenText {
    node: usize,
    left: LayoutUnit,
    /// Отрезок в нём уже есть — последний в списке.
    drawn: bool,
}

/// Отрезки текстового узла из последней раскладки его строчного контекста.
#[derive(Default)]
pub(crate) struct NodeRuns {
    /// Текст узла после обработки пробелов (без вставленных раскладкой ZWSP).
    pub text: String,
    pub runs: Vec<Run>,
    /// Определяющие боксы линий `text-decoration` отрезков.
    pub lines: Vec<LineBoxes>,
    /// Начало текста узла в тексте контекста и вставленные раскладкой символы в нём.
    base: usize,
    generated: Vec<usize>,
}

impl NodeRuns {
    /// Позиция символа контекста `t` в обработанном тексте узла.
    fn offset(&self, t: usize) -> u32 {
        (t - self.base - self.generated.iter().filter(|&&g| g < t).count()) as u32
    }
}

/// Элементы строчного контекста корня: от стилей и текста, не от размеров.
pub(crate) struct Prepared {
    pieces: Vec<Piece>,
    text: Vec<char>,
    root: Metrics,
    /// Строчные боксы контекста.
    boxes: Vec<usize>,
    /// Корень сохраняет пробелы (`white-space`).
    keeps_spaces: bool,
    /// Первая строка контекста — первая форматированная элемента; имеет смысл при `text-indent`.
    first_line: bool,
    /// Ширины текстовых элементов строки по узлу и диапазону `text`: элемент меряется один раз за
    /// раскладку, сколько бы раз его ни спрашивали разрыв строк, `shape`, повтор строки у плавающих
    /// и повторные замеры Taffy (Blink формирует текст элемента один раз, `InlineNode::ShapeText`,
    /// inline_node.cc:1541, и берёт ширины подотрезков из результата).
    widths: RefCell<HashMap<(usize, usize, usize), LayoutUnit>>,
    /// Текстовые элементы со знаками шириной меньше нуля.
    falling: falling::Memo,
    /// Открывающие отрезки боксов без своего фрагмента; без аннотаций ruby — пусто.
    culled: Vec<bool>,
}

/// Пробел в начале строки схлопнут: текстового элемента не начинает и не продолжает.
fn skipped(pc: &Piece, content: bool) -> bool {
    !content && pc.collapsible_space()
}

/// Ширина отрезка в строке от `x`; `content` — до него в строке было содержимое.
fn piece_width(pc: &Piece, w: LayoutUnit, x: LayoutUnit, content: bool) -> LayoutUnit {
    match pc.kind {
        P::Tab => pc.tab.map_or(ZERO, |t| t.width(x)),
        P::Space if skipped(pc, content) => ZERO,
        P::Forced | P::Control | P::Zwsp | P::Float | P::Oof | P::Annot | P::ColClose => ZERO,
        _ => w,
    }
}

/// Колонка ruby, открытая отрезком `open`: отрезки `Annot` и `ColClose`.
fn column(p: &[Piece], open: usize) -> (usize, usize) {
    let (mut depth, mut annot) = (0, open);
    for (k, pc) in p.iter().enumerate().skip(open) {
        match pc.kind {
            P::ColOpen => depth += 1,
            P::Annot if depth == 1 => annot = k,
            P::ColClose if depth == 1 => return (annot, k),
            P::ColClose => depth -= 1,
            _ => {}
        }
    }
    unreachable!("колонка ruby закрыта")
}

#[derive(Clone, Copy, Debug)]
struct Span {
    start: usize,
    end: usize,
    forced: bool,
    /// `text-indent` строки: входит в её ширину и в позиции табуляции.
    indent: LayoutUnit,
}

/// Жадный разрыв строк (Blink `LineBreaker`): строка рвётся в последней возможности разрыва
/// перед отрезком, который в неё не помещается; без ограничения — только принудительно.
/// `indent(первая, после принудительного разрыва)` — отступ строки.
fn break_lines(
    p: &[Piece],
    w: &[LayoutUnit],
    limit: Option<LayoutUnit>,
    min: bool,
    indent: &dyn Fn(bool, bool) -> LayoutUnit,
    run: &dyn Runs,
) -> Vec<Span> {
    let mut lines = Vec::new();
    let mut i = 0;
    let mut forced = false;
    let mut own = ZERO;
    let mut same = false;
    loop {
        if !same {
            own = indent(i == 0, forced);
        }
        let line = next_line(p, w, (i, own), limit, min, run, &mut |_, _, _| None);
        i = line.end;
        forced = line.forced;
        same = min && own == ZERO && !forced && indent(false, false) != ZERO && same_min_line(p, w, &line);
        lines.push(line);
        if i >= p.len() {
            return lines;
        }
    }
}

/// Слово после строки `line` min-content у Blink — в той же строке, без своего отступа: текстовый
/// элемент с её начала `HandleTextForFastMinContent` (line_breaker.cc:1862) меряет по словам за один
/// заход, кроме последнего слова, которое продолжается за элементом.
fn same_min_line(p: &[Piece], w: &[LayoutUnit], line: &Span) -> bool {
    let e = line.end;
    if e >= p.len() || !continues(p, e) {
        return false;
    }
    let first = (line.start..e).rev().find(|&k| !continues(p, k)).unwrap_or(line.start);
    if w[line.start..first].iter().any(|&w| w != ZERO) {
        return false;
    }
    let mut k = e + 1;
    while k < p.len() && !p[k].brk && continues(p, k) {
        k += 1;
    }
    p.get(k).is_none_or(|next| next.brk || next.kind == P::Forced)
}

/// Строка с отрезка `start` с отступом `indent` (с него начинается позиция, `position_`,
/// line_breaker.cc:883) при ширине `limit`; `min` — для min-content. Плавающий бокс в
/// строке отдаётся `float` с шириной содержимого перед ним и шириной строки; размещённый в
/// этой строке возвращает новую ширину строки (Blink `LineBreaker::HandleFloat`). Если до
/// переполнения нет возможности разрыва, слово рвётся между графемами, где это разрешает
/// `overflow-wrap` (Blink `HandleOverflow` и повтор строки с `override_break_anywhere_`).
fn next_line(
    p: &[Piece],
    w: &[LayoutUnit],
    (start, indent): (usize, LayoutUnit),
    mut limit: Option<LayoutUnit>,
    min: bool,
    run: &dyn Runs,
    float: &mut dyn FnMut(usize, LayoutUnit, LayoutUnit) -> Option<LayoutUnit>,
) -> Span {
    let n = p.len();
    // Позицию в строке читают только сравнение с пределом, плавающий и табуляция; без предела
    // (max-content) её не читает никто, и текстовый элемент строки не меряется вовсе (его ширину
    // один раз берёт `shape`). С пределом конец элемента строки меряется, только когда его читают.
    let exact = limit.is_some();
    let at = |a: At| match a {
        At::X(v) => v,
        At::Run { s, x0, e } if s < e => x0 + run.width(s, e),
        At::Run { s, x0, .. } => x0 + w[s].clamp_negative_to_zero(),
    };
    let mut known: Option<Known> = None;
    let mut over = |a: At, l: LayoutUnit| over_limit(p, w, run, &mut known, a, l, &at);
    let mut i = start;
    let (mut x, mut content_x) = (At::X(indent), At::X(indent));
    let mut content = false;
    let mut cand: Option<usize> = None;
    // Возможности разрыва до переполнения: отрезок и позиция конца содержимого перед ним
    // (замеряется, только если её прочтут: разрыв после мягкого переноса).
    let mut cands: Vec<(usize, At)> = Vec::new();
    let mut emergency: Option<usize> = None;
    let mut forced = false;
    // Текстовый элемент строки, в котором лежит отрезок: первый отрезок и `x` перед ним.
    let mut run_start: Option<(usize, LayoutUnit)> = None;
    // Элементы со знаками шириной меньше нуля, вошедшие в строку целиком.
    let mut placed: Vec<Placed> = Vec::new();
    while i < n {
        let pc = &p[i];
        // Blink `LineBreaker::HandleBlockInInline`: блок — один на строке, перед ним и после него
        // принудительный разрыв; теги после него — на следующей строке.
        if pc.kind == P::Block {
            return Span {
                start,
                end: i.max(start + 1),
                forced: true,
                indent,
            };
        }
        // Строка min-content переполнена с начала (`kOverflow`, line_breaker.cc:1029): кончается после
        // первого же элемента, за которым её можно разорвать, — и при отступе или полях меньше нуля.
        if min && i > start && content && (pc.brk || pc.emergency.usable(true)) && !continues(p, i) {
            break;
        }
        if i > start && content && pc.brk && cand.is_none_or(|c| p[c].start != pc.start) {
            if let Some(l) = limit
                && over(content_x, l)
            {
                break;
            }
            cand = Some(i);
            cands.push((i, content_x));
        }
        if i > start && content && pc.emergency.usable(min) {
            emergency = Some(i);
        }
        if pc.kind == P::Forced {
            i += 1;
            forced = true;
            break;
        }
        if pc.kind == P::Float
            && let Some(l) = limit
            && let Some(nl) = float(i, at(content_x), l)
        {
            limit = Some(nl);
        }
        let text = matches!(pc.kind, P::Word | P::Space) && !skipped(pc, content);
        let joined = text
            && i > start
            && run_start.is_some()
            && p[i - 1].node == pc.node
            && p[i - 1].end == pc.start
            && matches!(p[i - 1].kind, P::Word | P::Space);
        if text
            && !joined
            && pc.tight
            && let Some(limit) = limit
            && let Some(f) = run.falling(i)
        {
            let limit = limit + LayoutUnit::from_raw(1);
            let line = LineBreaker { p, runs: run, start, limit, min, indent };
            if line.after_close(&f, i) {
                cands.push((i + 1, content_x));
            }
            let earlier = |placed: &[Placed], any| {
                line.rewind(placed, any, &|a, b| candidate(p, &cands, emergency, any, (a, b), limit, &at))
            };
            match line.place(f, i, at(x), &mut placed, &earlier) {
                Place::End(k) => {
                    i = k;
                    break;
                }
                Place::Whole { next, x: end, content_x: c } => {
                    content |= p[i..next].iter().any(Piece::content);
                    (x, content_x) = (At::X(end), At::X(c));
                    run_start = None;
                    i = next;
                    continue;
                }
            }
        }
        // Внутри текстового элемента строки позиция не нужна (ею меряется только табуляция).
        let wi = piece_width(pc, w[i], if joined { ZERO } else { at(x) }, content);
        let soft = pc.soft();
        // Ширина текстового элемента строки — один замер (`SnappedWidth`), как в `shape`.
        let end_x = if text {
            if !joined {
                run_start = Some((i, at(x)));
            }
            let (s, x0) = run_start.expect("текстовый элемент строки начат");
            if exact {
                At::Run { s, x0, e: i }
            } else {
                At::X(at(x) + wi)
            }
        } else {
            run_start = None;
            At::X(at(x) + wi)
        };
        if !soft
            && wi > ZERO
            && !placed.is_empty()
            && let Some(limit) = limit
            && over(end_x, limit)
        {
            let limit = limit + LayoutUnit::from_raw(1);
            let line = LineBreaker { p, runs: run, start, limit, min, indent };
            let earlier = |any| {
                line.rewind(&placed, any, &|a, b| candidate(p, &cands, emergency, any, (a, b), limit, &at))
            };
            if let Some(k) = earlier(false).or_else(|| earlier(true)) {
                i = k;
                break;
            }
        } else if !soft
            && wi > ZERO
            && let (Some(l), Some(c)) = (limit, cand.or(emergency))
            && over(end_x, l)
        {
            // Разрыв после мягкого переноса требует места под дефис: иначе — раньше.
            i = if cand.is_some() {
                cands
                    .iter()
                    .rev()
                    .find(|&&(c, cx)| at(cx) + trailing_hyphen(&p[..c]) <= l)
                    .map_or(c, |&(c, _)| c)
            } else {
                c
            };
            break;
        }
        x = end_x;
        if !soft {
            content_x = x;
        }
        content |= pc.content();
        // Колонка ruby — атомарная единица строки шириной `w` открывающего отрезка.
        i = if pc.kind == P::ColOpen {
            column(p, i).1 + 1
        } else {
            i + 1
        };
    }
    // Закрывающие теги после принудительного разрыва — в той же строке.
    if forced {
        while i < n && p[i].kind == P::Close {
            i += 1;
        }
    }
    Span {
        start,
        end: i,
        forced,
        indent,
    }
}

/// Последняя возможность разрыва среди отрезков `from..to`: `any` — и между графемами. После мягкого
/// переноса нужно место под дефис.
fn candidate(
    p: &[Piece],
    cands: &[(usize, At)],
    emergency: Option<usize>,
    any: bool,
    (from, to): (usize, usize),
    limit: LayoutUnit,
    at: &dyn Fn(At) -> LayoutUnit,
) -> Option<usize> {
    let range = from..to;
    if any {
        return emergency.filter(|k| range.contains(k));
    }
    let fits = |&&(c, x): &&(usize, At)| range.contains(&c) && at(x) + trailing_hyphen(&p[..c]) <= limit;
    cands.iter().rev().find(fits).map(|&(c, _)| c)
}

/// Позиция в строке [`next_line`]: известная или конец текстового элемента строки — отрезки
/// `s..=e` от `x0`, ширина которых ещё не замерена.
#[derive(Clone, Copy)]
enum At {
    X(LayoutUnit),
    Run { s: usize, x0: LayoutUnit, e: usize },
}

/// Что известно в [`next_line`] о текстовом элементе строки с отрезка `s` от `x0` при пределе
/// `l`: конец `fit` (отрезки `s..=fit`) в предел помещается, конец `over` — нет.
struct Known {
    s: usize,
    x0: LayoutUnit,
    l: LayoutUnit,
    fit: Option<usize>,
    over: Option<usize>,
}

/// Отрезок `k` продолжает текстовый элемент строки отрезка `k - 1` (как `joined` в [`next_line`]).
fn continues(p: &[Piece], k: usize) -> bool {
    let text = |q: &Piece| matches!(q.kind, P::Word | P::Space);
    k > 0
        && text(&p[k])
        && text(&p[k - 1])
        && p[k - 1].node == p[k].node
        && p[k - 1].end == p[k].start
}

/// Позиция `a` за пределом `l` (`at(a) > l`) в [`next_line`]. Конец текстового элемента строки
/// растёт с каждым его отрезком (ширина подотрезка — из одного формирования, Blink
/// `ShapeResultView`, line_breaker.cc:1701), поэтому замер одного конца решает и за ближние:
/// поместился — помещаются и все до него (текст со знаками шириной меньше нуля — [`falling`]). Замер
/// пробует спрашиваемый конец, до которого элемент помещается по сумме ширин отрезков, а
/// непоместившийся конец меряется сам (он и кончает строку): на строку — два замера вместо замера
/// до каждой возможности разрыва (сумма длин префиксов строки). Конец, левее которого ширина
/// падает (стык с отрицательным кернингом), выводом не решается: вывод «за пределом — и все после»
/// и проба висячего пробела разошлись бы с замером (тест
/// `breaks_match_measuring_every_end_when_width_falls`).
fn over_limit(
    p: &[Piece],
    w: &[LayoutUnit],
    run: &dyn Runs,
    known: &mut Option<Known>,
    a: At,
    l: LayoutUnit,
    at: &dyn Fn(At) -> LayoutUnit,
) -> bool {
    let At::Run { s, x0, e } = a else {
        return at(a) > l;
    };
    if s == e {
        return at(a) > l;
    }
    let k = match known {
        Some(k) if k.s == s && k.x0 == x0 && k.l == l => k,
        _ => known.insert(Known { s, x0, l, fit: None, over: None }),
    };
    if k.fit.is_some_and(|f| e <= f) {
        return false;
    }
    // Дальний конец, до которого элемент помещается по сумме ширин отрезков.
    let mut est = w[s..=e].iter().fold(x0, |a, &b| a + b);
    // Пробуется конец, который [`next_line`] спрашивает (не мягкий: не висячий пробел).
    let (mut j, mut probe) = (e, e);
    while j + 1 < p.len()
        && continues(p, j + 1)
        && k.over.is_none_or(|o| j + 1 < o)
        && est + w[j + 1] <= l
    {
        j += 1;
        est += w[j];
        if !p[j].soft() {
            probe = j;
        }
    }
    let j = probe;
    if j > e {
        if x0 + run.width(s, j) <= l {
            k.fit = Some(j);
            return false;
        }
        k.over = Some(j);
    }
    let v = x0 + run.width(s, e) > l;
    if v {
        k.over = Some(e);
    } else {
        k.fit = Some(e);
    }
    v
}

/// Ширины отрезков строки после схлопывания и висячих пробелов в её конце.
struct Shaped {
    w: Vec<LayoutUnit>,
    removed: Vec<bool>,
    hanging: Vec<bool>,
    /// Отрезок внутри колонки ruby (после `ColOpen` до `ColClose` включительно).
    inner: Vec<bool>,
    total: LayoutUnit,
    hang: LayoutUnit,
}

/// Подстрока колонки ruby (база или аннотация) после `ruby-align`.
struct SubLine {
    sh: Shaped,
    /// Расширение слева у первого растяжимого отрезка: глифы и атомарный бокс сдвинуты на него.
    lead: Vec<LayoutUnit>,
    trail: Vec<LayoutUnit>,
    /// Растяжение изменило ширину отрезка: глифы не подряд с соседями.
    grown: Vec<bool>,
    /// Сдвиг начала подстроки, если растянуть нечего (Blink `kRubyLinePlaceholder`).
    pre: LayoutUnit,
}

fn shape_line(p: &[Piece], w: &[LayoutUnit], s: Span) -> Shaped {
    let len = s.end - s.start;
    let mut out = Shaped {
        w: Vec::with_capacity(len),
        removed: vec![false; len],
        hanging: vec![false; len],
        inner: vec![false; len],
        total: ZERO,
        hang: ZERO,
    };
    let mut x = s.indent;
    let mut content = false;
    let mut inside = s.start;
    for (k, pc) in p[s.start..s.end].iter().enumerate() {
        // Отрезки колонки ruby места в строке не занимают: оно — у открывающего отрезка.
        if s.start + k < inside {
            out.inner[k] = true;
            out.w.push(ZERO);
            continue;
        }
        if pc.kind == P::ColOpen {
            inside = column(p, s.start + k).1 + 1;
        }
        let wi = piece_width(pc, w[s.start + k], x, content);
        if skipped(pc, content) {
            out.removed[k] = true;
        }
        content |= pc.content();
        x += wi;
        out.w.push(wi);
    }
    for (k, pc) in p[s.start..s.end].iter().enumerate().rev() {
        match pc.kind {
            P::Open | P::Close | P::Float | P::Oof | P::Zwsp | P::Forced | P::Control => {}
            P::Space if pc.collapsible_space() => {
                out.w[k] = ZERO;
                out.removed[k] = true;
            }
            P::Space | P::Tab if pc.soft() => {
                out.hang += out.w[k];
                out.hanging[k] = true;
            }
            _ => break,
        }
    }
    out.total = out.w.iter().fold(s.indent, |a, &b| a + b);
    out
}

/// `text-align: justify`: свободное место делится между пробелами строки. Без пробелов или
/// свободного места — `false` (выравнивание к началу).
fn justify(p: &[Piece], s: Span, sh: &mut Shaped, space: LayoutUnit) -> bool {
    if space <= ZERO {
        return false;
    }
    let opps: Vec<usize> = (0..s.end - s.start)
        .filter(|&k| p[s.start + k].kind == P::Space && !sh.removed[k] && !sh.inner[k] && !sh.hanging[k])
        .collect();
    if opps.is_empty() {
        return false;
    }
    let mut prev = ZERO;
    for (j, &k) in opps.iter().enumerate() {
        let cum = LayoutUnit::from_f32(space.to_f32() * (j + 1) as f32 / opps.len() as f32);
        sh.w[k] += cum - prev;
        prev = cum;
    }
    sh.total += space;
    true
}

/// Сдвиг строки по `text-align` (Blink `LineOffsetForTextAlign`); `space` — свободное место.
pub(crate) fn align_offset(align: Align, rtl: bool, space: LayoutUnit) -> LayoutUnit {
    let physical = match align {
        Align::Start | Align::Justify if rtl => Align::Right,
        Align::Start | Align::Justify => Align::Left,
        Align::End if rtl => Align::Left,
        Align::End => Align::Right,
        a => a,
    };
    match physical {
        Align::Left if rtl => space.min(ZERO),
        Align::Left => ZERO,
        Align::Right if rtl => space,
        Align::Right => space.max(ZERO),
        _ => {
            let half = space / 2;
            if !rtl {
                half.max(ZERO)
            } else if space > ZERO {
                half
            } else {
                space
            }
        }
    }
}

/// Место строки между плавающими (Blink `LayoutOpportunity`) — от края содержимого и верха
/// содержимого корня.
#[derive(Clone, Copy, Debug)]
struct Opportunity {
    x: LayoutUnit,
    y: LayoutUnit,
    width: LayoutUnit,
    /// `None` — ниже плавающих ничего не сужает.
    height: Option<LayoutUnit>,
}

/// Полоса между плавающими постоянной ширины.
#[derive(Clone, Copy, Debug)]
struct Band {
    /// Отрезок `FloatContext`; `None` — ниже всех плавающих.
    segment: Option<usize>,
    y: LayoutUnit,
    x: LayoutUnit,
    right: LayoutUnit,
}

impl Band {
    /// Полоса сужает место `x..right`. Края из Taffy — `f32`: расхождение в единицу `LayoutUnit` —
    /// округление, не плавающий.
    fn narrows(&self, x: LayoutUnit, right: LayoutUnit) -> bool {
        let eps = LayoutUnit::from_raw(1);
        self.x > x + eps || self.right + eps < right
    }
}

/// Места строки сверху вниз (Blink `IterateAllLayoutOpportunities`): наибольшие прямоугольники между
/// плавающими; с одного верха — от широкого и низкого к узкому и высокому. Последнее — ниже всех
/// плавающих, во всю ширину.
struct Opportunities {
    bands: Vec<Band>,
    /// Полосы `first..=last` очередного прямоугольника.
    first: usize,
    last: usize,
}

impl Opportunities {
    /// Полоса `k`; `fetch` — полоса за данным отрезком.
    fn band(&mut self, k: usize, fetch: &dyn Fn(Option<usize>) -> Band) -> Band {
        while self.bands.len() <= k {
            let after = self.bands.last().and_then(|b| b.segment);
            self.bands.push(fetch(after));
        }
        self.bands[k]
    }

    fn new() -> Opportunities {
        Opportunities { bands: Vec::new(), first: 0, last: 0 }
    }

    fn next(&mut self, fetch: &dyn Fn(Option<usize>) -> Band) -> Opportunity {
        loop {
            let top = self.band(self.first, fetch);
            let (mut x, mut right) = (top.x, top.right);
            for k in self.first + 1..=self.last {
                let b = self.band(k, fetch);
                (x, right) = (x.max(b.x), right.min(b.right));
            }
            // Прямоугольник, который продолжается вверх, уже был — с верхом выше.
            let open = self.first > 0 && !self.bands[self.first - 1].narrows(x, right);
            if open && top.segment.is_some() {
                self.narrower();
                continue;
            }
            let below = match self.bands[self.last].segment {
                Some(_) => Some(self.band(self.last + 1, fetch)),
                None => None,
            };
            match below {
                Some(b) => {
                    self.last += 1;
                    if !b.narrows(x, right) {
                        continue;
                    }
                }
                None => self.narrower(),
            }
            return Opportunity {
                x,
                y: top.y,
                width: right - x,
                height: below.map(|b| b.y - top.y),
            };
        }
    }

    /// Остальные места с того же верха — ещё уже: пропустить (после места без нижнего края их нет).
    fn narrower(&mut self) {
        self.first += 1;
        self.last = self.first;
    }

    /// Ниже верха строки есть начало плавающего: Blink `ShouldPushFloatAfterLine` по
    /// `LastFloatBlockStart`.
    fn starts_below(&mut self, fetch: &dyn Fn(Option<usize>) -> Band, y: LayoutUnit) -> bool {
        let mut k = 0;
        loop {
            let b = self.band(k, fetch);
            if b.segment.is_none() {
                return false;
            }
            let next = self.band(k + 1, fetch);
            if next.y > y && next.narrows(b.x, b.right) {
                return true;
            }
            k += 1;
        }
    }
}

/// Размещает плавающий бокс в контексте блочного форматирования не выше `y` (от рамки корня
/// строк); возвращает место поля.
fn place_float(ctx: &mut BlockContext<'_>, c: &Child, style: &Style, y: f32) -> Point<f32> {
    let size = Size {
        width: c.out.size.width + c.margin.left + c.margin.right,
        height: c.out.size.height + c.margin.top + c.margin.bottom,
    };
    let dir = style
        .float
        .float_direction()
        .unwrap_or(FloatDirection::Left);
    ctx.place_floated_box(size, y, dir, style.clear, false)
}

/// Атомарный строчный или плавающий бокс после раскладки.
pub(crate) struct Child {
    pub out: LayoutOutput,
    /// Поля без `auto` (как 0).
    pub margin: Rect<f32>,
    ascent: LayoutUnit,
    descent: LayoutUnit,
}

enum Keyword {
    Measure(AvailableSpace),
    Exact(f32),
}

/// Taffy `resolve_sizing_keyword` для ширины.
fn sizing_keyword(d: Dimension, stretch: Option<f32>, basis: Option<f32>) -> Option<Keyword> {
    match d.tag() {
        CompactLength::MIN_CONTENT_TAG => Some(Keyword::Measure(AvailableSpace::MinContent)),
        CompactLength::MAX_CONTENT_TAG => Some(Keyword::Measure(AvailableSpace::MaxContent)),
        CompactLength::FIT_CONTENT_PX_TAG => {
            Some(Keyword::Measure(AvailableSpace::Definite(d.value())))
        }
        CompactLength::FIT_CONTENT_PERCENT_TAG => {
            basis.map(|b| Keyword::Measure(AvailableSpace::Definite(b * d.value())))
        }
        CompactLength::FIT_CONTENT_KEYWORD_TAG => {
            stretch.map(|s| Keyword::Measure(AvailableSpace::Definite(s)))
        }
        CompactLength::STRETCH_TAG => stretch.map(Keyword::Exact),
        _ => None,
    }
}

/// Taffy `resolve_relative_offset`.
fn relative_offset(s: &Style, parent: Size<Option<f32>>, rtl: bool) -> PhysicalOffset {
    if s.position != Position::Relative {
        return PhysicalOffset::default();
    }
    let l = s.inset.left.maybe_resolve(parent.width, resolve);
    let r = s.inset.right.maybe_resolve(parent.width, resolve);
    let t = s.inset.top.maybe_resolve(parent.height, resolve);
    let b = s.inset.bottom.maybe_resolve(parent.height, resolve);
    let x = if rtl {
        r.map(|v| -v).or(l)
    } else {
        l.or(r.map(|v| -v))
    };
    PhysicalOffset {
        left: unit(x.unwrap_or(0.0)),
        top: unit(t.or(b.map(|v| -v)).unwrap_or(0.0)),
    }
}

/// Taffy `compute_scrollable_overflow_contribution`.
pub(crate) fn overflow_contribution(
    location: Point<f32>,
    size: Size<f32>,
    rect: Rect<f32>,
    s: &Style,
    parent_scrolls: bool,
) -> Rect<f32> {
    let scroll = s.overflow.x.is_scroll_container() || s.overflow.y.is_scroll_container();
    let contained = s.contain().contains_scrollable_overflow();
    let px = !scroll && !contained && s.overflow.x == Overflow::Visible;
    let py = !scroll && !contained && s.overflow.y == Overflow::Visible;
    let w = if px {
        size.width.max(rect.right)
    } else {
        size.width
    };
    let h = if py {
        size.height.max(rect.bottom)
    } else {
        size.height
    };
    if w <= 0.0 || h <= 0.0 {
        return Rect::ZERO;
    }
    let sx = if px { rect.left.min(0.0) } else { 0.0 };
    let sy = if py { rect.top.min(0.0) } else { 0.0 };
    let c = Rect {
        left: location.x + sx,
        right: location.x + w,
        top: location.y + sy,
        bottom: location.y + h,
    };
    if parent_scrolls && (c.right <= 0.0 || c.bottom <= 0.0) {
        Rect::ZERO
    } else {
        c
    }
}

pub(crate) fn unite(a: Rect<f32>, b: Rect<f32>) -> Rect<f32> {
    Rect {
        left: a.left.min(b.left),
        right: a.right.max(b.right),
        top: a.top.min(b.top),
        bottom: a.bottom.max(b.bottom),
    }
}

/// Открытый строчный бокс при размещении строки.
#[derive(Clone, Copy)]
struct OpenBox {
    node: usize,
    piece: usize,
    /// Слот бокса в текущей строке (сдвиг `vertical-align`).
    slot: usize,
    left: LayoutUnit,
    rel: PhysicalOffset,
}

impl<T: LayoutTree> BoxTree<'_, T> {
    pub(crate) fn cs(&self, n: usize) -> &ComputedStyle {
        match &self.nodes[n].kind {
            Kind::Element { cs, .. }
            | Kind::Anonymous { cs }
            | Kind::Break { cs, .. }
            | Kind::Text { cs, .. } => cs,
            Kind::View => unreachable!("у окна нет вычисленного стиля"),
        }
    }

    /// Метрики бокса со стилем узла `n` (Blink `InlineBoxState::ComputeTextMetrics`,
    /// `FontHeight::AddLeading`).
    fn metrics(&self, n: usize) -> Metrics {
        let cs = self.cs(n);
        let font = self.measure.metrics(cs);
        let line_height = self.line_height(cs, font);
        let leading = line_height - (font.ascent + font.descent);
        let ascent_leading = half_leading(line_height, font, self.measure.layout_zoom());
        Metrics {
            font,
            ascent: font.ascent + ascent_leading,
            descent: font.descent + (leading - ascent_leading),
        }
    }

    /// `InlineBoxState::AccumulateUsedFonts` для текста `s`: объединение подъёма и спуска всех
    /// использованных шрифтов с полуведущим по их `line_spacing`.
    fn used_height(&self, n: usize, s: &str) -> Height {
        let cs = self.cs(n);
        crate::font_select::pass_used_fonts(self.measure, cs, s).into_iter().fold(None, |acc, f| {
            let leading = f.line_spacing - (f.ascent + f.descent);
            let a = half_leading(f.line_spacing, f, self.measure.layout_zoom());
            unite_height(acc, Some((f.ascent + a, f.descent + (leading - a))))
        })
    }

    /// Вычисленный `line-height` в единицах раскладки (Blink `ComputedLineHeightAsFixed`).
    pub(crate) fn line_height(&self, cs: &ComputedStyle, font: FontMetrics) -> LayoutUnit {
        match convert::line_height(cs) {
            LineHeight::Normal => font.line_spacing,
            LineHeight::Percent(p) => LayoutUnit::from_f32(
                LayoutUnit::from_f32_round(convert::font_size(cs)).to_f32() * p / 100.0,
            ),
            LineHeight::Px(v) => LayoutUnit::from_f32_round(v),
        }
    }

    /// `vertical-align` бокса `c` в строчном боксе `parent` (Blink `ApplyBaselineShift`).
    fn vertical_align(&self, c: usize, parent: usize) -> Va {
        let cs = self.cs(c);
        // `ComputedFontSizeAsFixed` родителя.
        let parent_size = || LayoutUnit::from_f32_round(convert::font_size(self.cs(parent)));
        match cs.get(CssProperty::VerticalAlign) {
            Some(Value::Ident(K::Sub)) => {
                Va::Shift(parent_size() / 5 + LayoutUnit::from_int(1))
            }
            Some(Value::Ident(K::Super)) => Va::Shift(
                -(parent_size() / 3 + LayoutUnit::from_int(1)),
            ),
            Some(Value::Ident(K::TextTop)) => Va::TextTop,
            Some(Value::Ident(K::TextBottom)) => Va::TextBottom,
            Some(Value::Ident(K::Top)) => Va::Top,
            Some(Value::Ident(K::Bottom)) => Va::Bottom,
            Some(Value::Ident(K::Middle)) => Va::Middle(
                self.measure
                    .x_height(self.cs(parent))
                    .map_or(ZERO, |x| LayoutUnit::from_f32_round(x / 2.0)),
            ),
            Some(Value::Ident(K::WebkitBaselineMiddle)) => Va::Middle(ZERO),
            Some(Value::Numeric(v, Unit::Length("px"))) => Va::Shift(-LayoutUnit::from_f64(*v)),
            // Проценты — от `line-height` самого бокса.
            Some(Value::Numeric(v, Unit::Percent)) => {
                let lh = self.line_height(cs, self.measure.metrics(cs));
                Va::Shift(-LayoutUnit::from_f32(lh.to_f32() * *v as f32 / 100.0))
            }
            _ => Va::Baseline,
        }
    }

    /// Ширина текста `s` бокса `node`. Символьный маркер списка — пробелы общей шириной
    /// `ListMarker::WidthOfSymbol` (Blink `ShapeResult::CreateForSpaces`): на слово с символом
    /// приходится вся ширина, на пробелы — ноль.
    fn text_width(&self, node: usize, s: &str) -> LayoutUnit {
        let cs = self.cs(node);
        if matches!(
            self.nodes[node].kind,
            Kind::Text {
                src: TextSrc::Symbol { .. },
                ..
            }
        ) {
            if s.chars().all(|c| c == ' ') {
                return ZERO;
            }
            // `ListMarker::WidthOfSymbol`: `Ascent()` — целое (`lroundf`), деление целое;
            // нулевой указанный размер шрифта — 0 (crbug 1228157).
            if crate::convert::font_size(cs) == 0.0 {
                return ZERO;
            }
            // `DisclosureSymbolSize`: указанный размер шрифта на 0,66.
            if s.starts_with(['\u{25B8}', '\u{25BE}']) {
                return LayoutUnit::from_f32(crate::convert::font_size(cs) * 0.66);
            }
            let ascent = self.measure.metrics(cs).ascent.to_f32().round() as i32;
            return LayoutUnit::from_int((ascent * 2 / 3 + 1) / 2 + 2);
        }
        if upright_text(cs) {
            // `kVerticalUpright`: у каждого знака продвижение по оси строки — вертикальное; без
            // `vmtx` это `height_fallback_` = `lroundf(ascent) + lroundf(descent)`
            // (`HarfBuzzGetGlyphVerticalAdvance`, `HarfBuzzFontData::UpdateFallbackMetricsAndScale`).
            let m = self.measure.metrics(cs);
            let em = (m.ascent + m.descent).to_f32();
            let (letter, word) = text::spacings(cs);
            let spaces = s.chars().filter(|&c| matches!(c, ' ' | '\u{A0}')).count();
            return LayoutUnit::from_f32((em + letter) * s.chars().count() as f32 + word * spaces as f32);
        }
        // Мягкий перенос ширины не имеет (`Character::TreatAsZeroWidthSpace`).
        if s.contains(SHY) {
            let s: String = s.chars().filter(|&c| c != SHY).collect();
            return self.measure.width(&s, cs);
        }
        self.measure.width(s, cs)
    }

    /// Ширина дефиса мягкого переноса: U+2010, при отсутствии в шрифте — `-` (`Hyphen`); интервалов
    /// у него нет.
    fn hyphen_width(&self, node: usize) -> LayoutUnit {
        let cs = self.cs(node);
        let width = |s| LayoutUnit::from_f32_ceil(self.measure.plain_width(s, cs));
        match width("\u{2010}") {
            w if w > ZERO => w,
            _ => width("-"),
        }
    }

    /// Ширина символов `start..end` текста контекста `text` у бокса `node`. Пробел в самом начале
    /// контекста без `word-spacing` (`ShapeResultSpacing::ComputeSpacing`: индекс 0), если корень
    /// пробелы не сохраняет (`allow_word_spacing_anywhere`, inline_node.cc:1708).
    fn range_width(&self, node: usize, text: &[char], start: usize, end: usize, keeps: bool) -> LayoutUnit {
        self.piece_text_width(node, &text[start..end].iter().collect::<String>(), start == 0 && !keeps)
    }

    /// [`BoxTree::range_width`] готовой строки `s`; `first` — с начала контекста, который пробелы не
    /// сохраняет.
    fn piece_text_width(&self, node: usize, s: &str, first: bool) -> LayoutUnit {
        let w = self.text_width(node, s);
        if first && s.starts_with(' ') {
            return w - LayoutUnit::from_f32(text::spacings(self.cs(node)).1);
        }
        w
    }

    /// [`BoxTree::range_width`] без округления — слагаемое позиции знака ([`falling`]).
    fn range_advance(&self, node: usize, text: &[char], start: usize, end: usize, keeps: bool) -> f32 {
        let cs = self.cs(node);
        if upright_text(cs) {
            return self.range_width(node, text, start, end, keeps).to_f32();
        }
        let s: String = text[start..end].iter().filter(|&&c| c != SHY).collect();
        let w = self.measure.text_width(&s, cs);
        if start == 0 && !keeps && s.starts_with(' ') { w - text::spacings(cs).1 } else { w }
    }

    /// Корень контекста сохраняет пробелы (`ShouldPreserveWhiteSpaces`).
    fn keeps_spaces(&self, n: usize) -> bool {
        convert::white_space_collapse(self.cs(n)).preserves_spaces()
    }

    fn collect_items(&self, b: &mut Builder, n: usize) {
        for &c in &self.nodes[n].children {
            self.collect_child(b, c);
        }
    }

    /// Роль строчного бокса `c` в ruby.
    fn ruby_role(&self, c: usize) -> Option<convert::Ruby> {
        let node = &self.nodes[c];
        let inline = matches!(node.kind, Kind::Element { level: Level::Inline, .. })
            && !node.style.position.is_out_of_flow()
            && node.style.float == taffy::Float::None;
        inline.then(|| convert::ruby(self.cs(c))).flatten()
    }

    /// Аннотация `rt` колонки: строчный бокс после `Annot`, затем конец колонки `ruby`.
    fn collect_annotation(&self, b: &mut Builder, rt: usize, ruby: usize) {
        b.opaque(Ty::Annot, rt);
        b.opaque(Ty::Open, rt);
        self.collect_items(b, rt);
        b.opaque(Ty::Close, rt);
        b.opaque(Ty::ColClose, ruby);
    }

    /// Дети `ruby` по колонкам (Blink `LayoutRubyColumn`): база — дети до `rt`, аннотация —
    /// `rt`. Колонка без аннотации не размечается.
    fn collect_ruby(&self, b: &mut Builder, r: usize) {
        let kids = &self.nodes[r].children;
        let nested = std::mem::replace(&mut b.in_column, true);
        let mut k = 0;
        while k < kids.len() {
            let rt = kids[k..]
                .iter()
                .position(|&c| self.ruby_role(c) == Some(convert::Ruby::Text))
                .map(|e| k + e);
            let Some(e) = rt else {
                for &c in &kids[k..] {
                    self.collect_child(b, c);
                }
                break;
            };
            b.opaque(Ty::ColOpen, r);
            for &c in &kids[k..e] {
                self.collect_child(b, c);
            }
            self.collect_annotation(b, kids[e], r);
            k = e + 1;
        }
        b.in_column = nested;
    }

    /// Blink `LayoutText::PreviousCharacter` (layout_text.cc:836): символ перед текстом; после
    /// атомарного бокса — из последнего в обходе дерева его потомка.
    fn previous_character(&self, b: &Builder) -> char {
        let Some(&prev) = b.text.last() else {
            return ' ';
        };
        if prev != ORC {
            return prev;
        }
        // Концы элементов не убывают: кончающиеся здесь — в хвосте.
        let atomic = b
            .items
            .iter()
            .rev()
            .take_while(|i| i.end == b.text.len())
            .find(|i| matches!(i.ty, Ty::Atomic | Ty::Block));
        match atomic {
            Some(it) => self.last_character(it.node).unwrap_or(' '),
            None => prev,
        }
    }

    /// Последний символ поддерева `n`; пустой строчный бокс и пустой текст — `None`.
    fn last_character(&self, n: usize) -> Option<char> {
        let node = &self.nodes[n];
        match &node.kind {
            Kind::Text { src: TextSrc::Node(id), .. } => self.tree.text(*id).chars().last(),
            Kind::Text { src: TextSrc::Generated { text, .. } | TextSrc::Symbol { text, .. }, .. } => {
                text.chars().last()
            }
            Kind::Break { .. } => Some(LF),
            Kind::Element { .. } | Kind::Anonymous { .. } | Kind::View => node
                .children
                .iter()
                .rev()
                .filter(|&&c| !self.nodes[c].style.position.is_out_of_flow())
                .find_map(|&c| self.last_character(c))
                .or_else(|| {
                    let inline_flow = matches!(node.kind, Kind::Element { level: Level::Inline, .. })
                        && node.style.display != taffy::Display::Flex;
                    (!inline_flow).then_some(' ')
                }),
        }
    }

    fn collect_child(&self, b: &mut Builder, c: usize) {
        let wrap = || convert::wraps(self.cs(self.parent[c]));
        let node = &self.nodes[c];
        match &node.kind {
            Kind::Text { src, cs } => {
                let s: Vec<char> = match src {
                    TextSrc::Node(id) => {
                        let t = self.tree.text(*id);
                        match crate::text_transform::kind(cs) {
                            Some(tt) => {
                                let prev = self.previous_character(b);
                                crate::text_transform::transform(t, tt, false, prev)
                                    .chars()
                                    .collect()
                            }
                            None => t.chars().collect(),
                        }
                    }
                    TextSrc::Generated { text, .. } | TextSrc::Symbol { text, .. } => {
                        text.chars().collect()
                    }
                };
                b.append_text(&s, c, Flags::of(cs), false);
            }
            Kind::Break { wbr: true, cs, .. } => b.break_opportunity(c, Flags::of(cs), false),
            Kind::Break { wbr: false, cs, .. } => b.append_text(&[LF], c, Flags::of(cs), true),
            Kind::Element { level, .. } => {
                if node.style.position.is_out_of_flow() {
                    b.opaque(Ty::Oof, c);
                } else if node.style.float != taffy::Float::None {
                    b.opaque(Ty::Float, c);
                } else if *level == Level::Inline {
                    match self.ruby_role(c) {
                        Some(convert::Ruby::Container) => {
                            b.opaque(Ty::Open, c);
                            self.collect_ruby(b, c);
                            b.opaque(Ty::Close, c);
                        }
                        // `rt` вне `ruby` — колонка с пустой базой (Blink оборачивает его в
                        // анонимный `LayoutRuby`).
                        Some(convert::Ruby::Text) => {
                            b.opaque(Ty::ColOpen, c);
                            let nested = std::mem::replace(&mut b.in_column, true);
                            self.collect_annotation(b, c, c);
                            b.in_column = nested;
                        }
                        None => {
                            b.opaque(Ty::Open, c);
                            self.collect_items(b, c);
                            b.opaque(Ty::Close, c);
                        }
                    }
                } else {
                    b.atomic(c, wrap());
                }
            }
            // Колонка ruby — в одной строке, блок в ней — атомарный (`SPEC.md`, «Остаток»).
            Kind::Anonymous { .. } if b.in_column => b.atomic(c, wrap()),
            Kind::Anonymous { cs } => b.block(c, Flags::of(cs)),
            Kind::View => unreachable!("окно — не ребёнок"),
        }
    }

    /// Ширина текста отрезков `a..=b` одним замером.
    fn run_width(&self, p: &Prepared, a: usize, b: usize) -> LayoutUnit {
        self.item_width(p, p.pieces[a].node, p.pieces[a].start, p.pieces[b].end)
    }

    /// Ширина текстового элемента строки — текста `start..end` бокса `node` — одним замером, один
    /// раз за раскладку (`Prepared::widths`).
    fn item_width(&self, p: &Prepared, node: usize, start: usize, end: usize) -> LayoutUnit {
        let key = (node, start, end);
        if let Some(&w) = p.widths.borrow().get(&key) {
            return w;
        }
        // `SnappedWidth().ClampNegativeToZero()` (`BreakText`, line_breaker.cc:1723; без переноса —
        // `HandleText`, :1501).
        let w = self.range_width(node, &p.text, start, end, p.keeps_spaces).clamp_negative_to_zero();
        p.widths.borrow_mut().insert(key, w);
        w
    }

    /// `shape_line` с шириной текстового элемента в строке одним замером: Blink округляет
    /// `SnappedWidth` один раз на элемент строки, а не на каждое слово и пробел.
    fn shape(&self, p: &Prepared, w: &[LayoutUnit], s: Span) -> Shaped {
        let mut sh = shape_line(&p.pieces, w, s);
        let pieces = &p.pieces[s.start..s.end];
        let text = |k: usize| {
            matches!(pieces[k].kind, P::Word | P::Space)
                && !sh.removed[k]
                && !sh.hanging[k]
                && !sh.inner[k]
        };
        let mut k = 0;
        while k < pieces.len() {
            if !text(k) {
                k += 1;
                continue;
            }
            let mut e = k + 1;
            while e < pieces.len()
                && text(e)
                && pieces[e].node == pieces[k].node
                && pieces[e].start == pieces[e - 1].end
            {
                e += 1;
            }
            if e - k > 1 {
                let sum = sh.w[k..e].iter().fold(ZERO, |a, &b| a + b);
                let item = self.item_width(p, pieces[k].node, pieces[k].start, pieces[e - 1].end);
                let delta = item - sum;
                sh.w[e - 1] += delta;
                sh.total += delta;
            } else if sh.w[k] < ZERO {
                sh.total -= sh.w[k];
                sh.w[k] = ZERO;
            }
            k = e;
        }
        // Строка рвётся после мягкого переноса: дефис входит в ширину отрезка один раз
        // (`LineBreaker::AddHyphen`).
        if let Some(k) = (0..pieces.len())
            .rev()
            .find(|&k| pieces[k].kind != P::Close)
        {
            sh.w[k] += pieces[k].hyphen;
            sh.total += pieces[k].hyphen;
        }
        sh
    }

    /// Первая строка контекста `n` — первая форматированная его элемента (Blink
    /// `LayoutBlockFlow::CanContainFirstFormattedLine`, layout_block_flow.cc:157): анонимный блок —
    /// только первым ребёнком или элементом flex и grid (маркер снаружи бокса не строит). Без
    /// `text-indent` ответ не нужен и не ищется.
    fn first_formatted_line(&self, n: usize) -> bool {
        let node = &self.nodes[n];
        if !matches!(node.kind, Kind::Anonymous { .. })
            || node.style.display != Display::Block
            || TextIndent::of(self.cs(n)).is_none()
        {
            return true;
        }
        let p = &self.nodes[self.parent[n]];
        p.children.first() == Some(&n) || matches!(p.style.display, Display::Flex | Display::Grid)
    }

    /// `text-indent` строки контекста `n`: `first` — первой, `after_break` — после принудительного
    /// разрыва; `basis` — доступная ширина.
    fn line_indent(&self, n: usize, p: &Prepared, first: bool, after_break: bool, basis: LayoutUnit) -> LayoutUnit {
        TextIndent::of(self.cs(n)).map_or(ZERO, |i| i.line(first && p.first_line, after_break, basis))
    }

    fn prepared(&mut self, n: usize) -> Rc<Prepared> {
        if let Some(p) = &self.nodes[n].prepared {
            return p.clone();
        }
        crate::counts::add(|c| c.prepares += 1);
        let mut b = Builder::default();
        self.collect_items(&mut b, n);
        b.remove_trailing_space_if_exists();
        let Builder { text, items, .. } = b;
        let mut owner = vec![0; text.len()];
        for (k, it) in items.iter().enumerate() {
            owner[it.start..it.end].fill(k);
        }
        let rules: Vec<BreakRules> = items
            .iter()
            .map(|it| BreakRules::new(it.flags, self.cs(it.node)))
            .collect();
        let breaks = |text: &[char], owner: &[usize]| -> Vec<bool> {
            (0..=text.len())
                .map(|t| {
                    t > 0 && t < text.len() && {
                        let k = owner[t - 1];
                        // Рядом с атомарным боксом разрыв есть при любом соседнем знаке (Blink
                        // `CanBreakAfterAtomicInline`, `CanBreakAfter`); перед пробелами — за ними.
                        let atomic = |t: usize| text[t] == ORC && items[owner[t]].ty == Ty::Atomic;
                        if atomic(t) || atomic(t - 1) && !matches!(text[t], ' ' | LF | '\r' | ZWSP) {
                            return rules[k].flags.wrap;
                        }
                        rules[k].allow(text, t)
                    }
                })
                .collect()
        };
        // Текст аннотаций ruby: разрыв до и после колонки — по тексту строки без них (Blink
        // `CanBreakAfterRubyColumn`), внутри аннотации — по её тексту.
        let mut ann = vec![false; text.len()];
        let mut in_ann = 0;
        for it in &items {
            match it.ty {
                Ty::Annot => in_ann += 1,
                Ty::ColClose => in_ann -= 1,
                _ if in_ann > 0 => ann[it.start..it.end].fill(true),
                _ => {}
            }
        }
        let full = breaks(&text, &owner);
        // Текст строки без аннотаций и места его знаков в `text`.
        let flow: Option<(Vec<char>, Vec<usize>)> = ann.contains(&true).then(|| {
            let at: Vec<usize> = (0..text.len()).filter(|&t| !ann[t]).collect();
            (at.iter().map(|&t| text[t]).collect(), at)
        });
        let mut brk = if let Some((flow_text, at)) = &flow {
            let flow_owner: Vec<usize> = at.iter().map(|&t| owner[t]).collect();
            let flow = breaks(flow_text, &flow_owner);
            let mut f = 0;
            (0..=text.len())
                .map(|t| {
                    let v = if t > 0 && t < text.len() && ann[t - 1] && ann[t] {
                        full[t]
                    } else {
                        flow[f]
                    };
                    if t < text.len() && !ann[t] {
                        f += 1;
                    }
                    v
                })
                .collect()
        } else {
            full
        };
        // После закрывающего тега бокса без переноса в родителе с переносом разрыв — по свойствам
        // родителя (Blink `HandleCloseTag`); он — за тегом, отрезок с номером элемента `from`
        // (пусто, пока таких разрывов нет).
        let mut from: Vec<usize> = Vec::new();
        let mut up = vec![(n, convert::wraps(self.cs(n)))];
        let mut in_ann = 0;
        for (k, it) in items.iter().enumerate() {
            match it.ty {
                Ty::Annot => in_ann += 1,
                Ty::ColClose => in_ann -= 1,
                Ty::Open => up.push((it.node, convert::wraps(self.cs(it.node)))),
                Ty::Close => {
                    let (_, inner_wraps) = up.pop().expect("открытый бокс в стеке");
                    let &(outer, outer_wraps) = up.last().expect("корень в стеке");
                    let t = it.start;
                    if in_ann > 0 || inner_wraps || !outer_wraps || brk[t] {
                        continue;
                    }
                    let cs = self.cs(outer);
                    let outer = BreakRules::new(Flags::of(cs), cs);
                    let (text, t) = match &flow {
                        Some((flow, at)) => (flow, at.partition_point(|&k| k < t)),
                        None => (&text, t),
                    };
                    if t > 0
                        && t < text.len()
                        && !matches!(text[t - 1], ' ' | '\t' | LF)
                        && outer.allow(text, t)
                    {
                        brk[it.start] = true;
                        from.resize(brk.len(), 0);
                        from[it.start] = k + 1;
                    }
                }
                _ => {}
            }
        }
        // Перед блоком разрыв принудительный: мягкий перенос дефиса не даёт.
        for it in items.iter().filter(|it| it.ty == Ty::Block) {
            brk[it.start] = false;
        }
        let keeps_spaces = self.keeps_spaces(n);
        let mut pieces = Vec::new();
        let mut boxes = Vec::new();
        // Открытые строчные боксы: родитель бокса для `vertical-align`.
        let mut open = vec![n];
        for (k, it) in items.iter().enumerate() {
            // Blink берёт метрики шрифта только в `HandleOpenTag` и для текста
            // (`ComputeTextMetrics`, `EnsureTextMetrics`); атомарный, плавающий и вынутый из потока
            // бокс шрифта не запрашивает: его высоты — из раскладки самого бокса.
            let metrics = match it.ty {
                Ty::Atomic | Ty::Float | Ty::Oof | Ty::Block => Metrics::default(),
                _ => self.metrics(it.node),
            };
            let va = match it.ty {
                Ty::Open | Ty::Atomic => {
                    self.vertical_align(it.node, *open.last().expect("корень в стеке"))
                }
                _ => Va::Baseline,
            };
            let emergency = if it.flags.wrap {
                Emergency::of(self.cs(it.node))
            } else {
                Emergency::No
            };
            let piece = |kind, start| Piece {
                kind,
                node: it.node,
                start,
                end: start + 1,
                brk: kind != P::Close && brk[start] && k >= from.get(start).copied().unwrap_or(0),
                emergency: Emergency::No,
                generated: it.generated,
                hyphen: ZERO,
                flags: it.flags,
                text_w: ZERO,
                tight: false,
                tab: None,
                metrics,
                used: None,
                va,
            };
            let cs = self.cs(it.node);
            match it.ty {
                Ty::Text => {
                    let (letter, word) = text::spacings(cs);
                    let tight = letter < 0.0 || word < 0.0;
                    let mut t = it.start;
                    while t < it.end {
                        let mut e = t + 1;
                        let kind = if text[t] == ' ' {
                            if it.flags.collapse != WhiteSpace::BreakSpaces {
                                while e < it.end && text[e] == ' ' {
                                    e += 1;
                                }
                            }
                            P::Space
                        } else {
                            // При `overflow-wrap` слово делится на графемы — возможные места
                            // разрыва при переполнении.
                            while e < it.end
                                && text[e] != ' '
                                && !brk[e]
                                && (emergency == Emergency::No
                                    || !grapheme_boundary(text[e - 1], text[e]))
                            {
                                e += 1;
                            }
                            P::Word
                        };
                        // Дефис — после мягкого переноса, где разрыв возможен; у разрыва за тегом
                        // бокса без переноса дефиса нет.
                        let hyphen = if kind == P::Word && text[e - 1] == SHY && brk[e] && from.get(e).is_none_or(|&f| f == 0) {
                            self.hyphen_width(it.node)
                        } else {
                            ZERO
                        };
                        let s: String = text[t..e].iter().collect();
                        // Символ маркера рисуется графикой: его `ShapeResult::CreateForSpaces` — пробелы
                        // первичного шрифта (inline_node.cc:1608), запасных шрифтов в нём нет.
                        let symbol = matches!(
                            self.nodes[it.node].kind,
                            Kind::Text { src: TextSrc::Symbol { .. }, .. }
                        );
                        let used = if !symbol && matches!(convert::line_height(self.cs(it.node)), LineHeight::Normal) {
                            self.used_height(it.node, &s)
                        } else {
                            None
                        };
                        let inside = kind == P::Word && t > 0 && text[t - 1] != ' ' && !brk[t];
                        pieces.push(Piece {
                            end: e,
                            hyphen,
                            emergency: if inside { emergency } else { Emergency::No },
                            text_w: self.piece_text_width(it.node, &s, t == 0 && !keeps_spaces),
                            used,
                            tight,
                            ..piece(kind, t)
                        });
                        t = e;
                    }
                }
                Ty::Control => match text[it.start] {
                    LF => pieces.push(piece(P::Forced, it.start)),
                    ZWSP => pieces.push(piece(P::Zwsp, it.start)),
                    '\t' => {
                        // Шрифт — корня контекста (`InlineNode::FontForTab`), `tab-size` — бокса.
                        let font = self.cs(n);
                        let space = self.measure.plain_width(" ", font);
                        let stop = TabStop::new(cs, font, space);
                        for t in it.start..it.end {
                            pieces.push(Piece {
                                text_w: LayoutUnit::from_f32_ceil(space),
                                tab: Some(if t == it.start { stop } else { stop.following() }),
                                ..piece(P::Tab, t)
                            });
                        }
                    }
                    _ => pieces.push(piece(P::Control, it.start)),
                },
                Ty::Open => {
                    boxes.push(it.node);
                    open.push(it.node);
                    pieces.push(piece(P::Open, it.start));
                }
                Ty::Close => {
                    open.pop();
                    pieces.push(piece(P::Close, it.start));
                }
                Ty::Atomic => pieces.push(piece(P::Atomic, it.start)),
                Ty::Float => pieces.push(piece(P::Float, it.start)),
                Ty::Oof => pieces.push(piece(P::Oof, it.start)),
                Ty::ColOpen => pieces.push(piece(P::ColOpen, it.start)),
                Ty::Annot => pieces.push(piece(P::Annot, it.start)),
                Ty::ColClose => pieces.push(piece(P::ColClose, it.start)),
                Ty::Block => pieces.push(piece(P::Block, it.start)),
            }
        }
        // Колонка ruby монолитна: внутри неё строка не рвётся.
        let mut inside = 0;
        for pc in &mut pieces {
            if inside > 0 {
                pc.brk = false;
                pc.emergency = Emergency::No;
            }
            match pc.kind {
                P::ColOpen => inside += 1,
                P::ColClose => inside -= 1,
                _ => {}
            }
        }
        // Направление обёртки — от содержащего блока, не от строчного бокса (Blink
        // `LayoutInline::CreateAnonymousContainerForBlockChildren`).
        let direction = self.nodes[n].style.direction;
        for pc in pieces.iter().filter(|pc| pc.kind == P::Block) {
            self.nodes[pc.node].style.direction = direction;
        }
        let culled = self.culled(&pieces);
        let p = Rc::new(Prepared {
            culled,
            pieces,
            text,
            root: self.metrics(n),
            boxes,
            keeps_spaces,
            first_line: self.first_formatted_line(n),
            widths: RefCell::new(HashMap::new()),
            falling: RefCell::new(Vec::new()),
        });
        self.nodes[n].prepared = Some(p.clone());
        p
    }

    /// Боксы, которым Blink не создаёт фрагмент (culled inline: `LayoutInline::
    /// ComputeInitialShouldCreateBoxFragment`, `BoxInfo::ShouldCreateBoxFragmentForChild`,
    /// `AppendAtomicInline`, `AppendBlockInInline`, `ExitInline`): их рамки — рамки содержимого.
    fn culled(&self, pieces: &[Piece]) -> Vec<bool> {
        if !pieces.iter().any(|pc| pc.kind == P::Annot) {
            return Vec::new();
        }
        let mut out = vec![false; pieces.len()];
        // Открытые боксы: отрезок и есть ли содержимое.
        let mut open: Vec<(usize, bool)> = Vec::new();
        for (i, pc) in pieces.iter().enumerate() {
            match pc.kind {
                P::Open => {
                    if let Some(&(up, _)) = open.last()
                        && (self.has_margin(pc.node)
                            || pc.va != Va::Baseline
                            || (pc.metrics.font.ascent, pc.metrics.font.descent)
                                != (pieces[up].metrics.font.ascent, pieces[up].metrics.font.descent))
                    {
                        out[up] = false;
                    }
                    out[i] = !self.has_margin(pc.node) && !self.own_fragment(pc.node);
                    open.push((i, false));
                }
                P::Close => {
                    if let Some((i, content)) = open.pop() {
                        out[i] &= content;
                        if let Some(up) = open.last_mut() {
                            up.1 |= content;
                        }
                    }
                }
                P::Atomic | P::Block => {
                    if let Some(up) = open.last_mut() {
                        out[up.0] = false;
                        up.1 = true;
                    }
                }
                P::Word | P::Space | P::Tab | P::Forced => {
                    if let Some(up) = open.last_mut() {
                        up.1 = true;
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// `ComputedStyle::MayHaveMargin`.
    fn has_margin(&self, n: usize) -> bool {
        self.nodes[n].style.margin != Rect::zero()
    }

    /// Свой фрагмент строчного бокса по его стилю, кроме полей.
    fn own_fragment(&self, n: usize) -> bool {
        let node = &self.nodes[n];
        let cs = self.cs(n);
        let set = |id| !matches!(cs.get(id), None | Some(Value::Ident(K::None)));
        node.claims.absolute
            || node.claims.fixed
            || node.style.padding != Rect::zero()
            || node.style.border != Rect::zero()
            || convert::has_background(cs)
            || [CssProperty::BoxShadow, CssProperty::OutlineStyle, CssProperty::AnchorName].into_iter().any(set)
            || crate::paint::stacking::groups(cs)
    }

    /// Поля, рамки и отступы строчного бокса; `auto` и проценты без основы — 0.
    fn edges(&self, n: usize, basis: Option<f32>) -> [Rect<f32>; 3] {
        let s = &self.nodes[n].style;
        [
            s.margin
                .map(|m| m.maybe_resolve(basis, resolve).unwrap_or(0.0)),
            s.border.resolve_or_zero(basis, resolve),
            s.padding.resolve_or_zero(basis, resolve),
        ]
    }

    /// Раскладка атомарного строчного или плавающего бокса `c` как у плавающего в Taffy:
    /// `width: auto` — по содержимому в пределах `inner` без полей.
    pub(crate) fn size_child(
        &mut self,
        c: usize,
        inner: AvailableSpace,
        parent: Size<Option<f32>>,
        run_mode: RunMode,
    ) -> Child {
        let s = &self.nodes[c].style;
        let margin = s
            .margin
            .map(|m| m.maybe_resolve(inner.into_option(), resolve).unwrap_or(0.0));
        let x_sum = margin.left + margin.right;
        let (known_w, avail_w) = match inner {
            AvailableSpace::Definite(w) => {
                let aw = (w - x_sum).max(0.0);
                match sizing_keyword(s.size.width, Some(aw), Some(w)) {
                    Some(Keyword::Measure(a)) => (None, a),
                    Some(Keyword::Exact(x)) => (Some(x), AvailableSpace::Definite(x)),
                    None => (None, AvailableSpace::Definite(aw)),
                }
            }
            other => match sizing_keyword(s.size.width, None, None) {
                Some(Keyword::Measure(a)) => (None, a),
                Some(Keyword::Exact(x)) => (Some(x), AvailableSpace::Definite(x)),
                None => (None, other),
            },
        };
        let known_h = if s.size.height.is_stretch() {
            parent.height.map(|h| h - margin.top - margin.bottom)
        } else {
            None
        };
        let display = s.display;
        let form = self.nodes[c].form.as_deref();
        let edge = form.map(|f| f.edge);
        let scroll = (s.overflow.x.is_scroll_container() || s.overflow.y.is_scroll_container())
            && !form.is_some_and(|f| f.ignores_overflow());
        let out = self.compute_node(
            NodeId::from(c),
            LayoutInput {
                known_dimensions: Size {
                    width: known_w,
                    height: known_h,
                },
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                parent_size: parent,
                available_space: Size {
                    width: avail_w,
                    height: AvailableSpace::MaxContent,
                },
                sizing_mode: SizingMode::InherentSize,
                axis: RequestedAxis::Both,
                run_mode,
                vertical_margins_are_collapsible: Line::FALSE,
            },
            None,
        );
        // Базовая линия атомарного бокса (CSS 2 §10.8.1): `inline-block` — последней строки,
        // у контейнера прокрутки — нижний край поля; flex и grid — первая.
        let baseline = match display {
            Display::Flex | Display::Grid => out.baselines.first,
            _ if scroll => None,
            _ => out.baselines.last.or(out.baselines.first),
        }
        .or_else(|| {
            let s = &self.nodes[c].style;
            let below = match edge? {
                Edge::Margin => return None,
                Edge::Border => 0.0,
                Edge::Content => {
                    let r = |v: taffy::LengthPercentage| v.resolve_or_zero(parent.width, resolve);
                    r(s.padding.bottom) + r(s.border.bottom)
                }
            };
            Some(out.size.height - below)
        });
        let height = unit(out.size.height + margin.top + margin.bottom);
        let (ascent, descent) = match baseline {
            Some(b) => {
                let a = unit(b + margin.top);
                (a, height - a)
            }
            None => (height, ZERO),
        };
        Child {
            out,
            margin,
            ascent,
            descent,
        }
    }

    /// Ширины отрезков и раскладка атомарных и плавающих при ширине содержимого `inner`.
    fn size_pieces(
        &mut self,
        p: &Prepared,
        inner: AvailableSpace,
        parent: Size<Option<f32>>,
        run_mode: RunMode,
    ) -> (Vec<LayoutUnit>, Vec<Option<Child>>) {
        let basis = inner.into_option();
        let mut w = Vec::with_capacity(p.pieces.len());
        let mut kids = Vec::with_capacity(p.pieces.len());
        for pc in &p.pieces {
            let mut child = None;
            let width = match pc.kind {
                P::Open | P::Close => {
                    let [m, b, pd] = self.edges(pc.node, basis);
                    unit(if pc.kind == P::Open {
                        m.left + b.left + pd.left
                    } else {
                        m.right + b.right + pd.right
                    })
                }
                P::Atomic | P::Float => {
                    let c = self.size_child(pc.node, inner, parent, run_mode);
                    let width = unit(c.out.size.width + c.margin.left + c.margin.right);
                    child = Some(c);
                    width
                }
                // Ширина строки блока — вся ширина содержимого; раскладка — на своей строке.
                P::Block => match inner {
                    AvailableSpace::Definite(_) => ZERO,
                    _ => unit(self.block_in_inline(pc.node, None, inner, parent, None).size.width),
                },
                _ => pc.text_w,
            };
            w.push(width);
            kids.push(child);
        }
        // Ширина колонки ruby — наибольшая из строк базы и аннотации (Blink
        // `LineBreaker::HandleRubyColumn`: `max(base_width, annotation_width)`); вложенные — раньше
        // внешней.
        for i in (0..p.pieces.len()).rev() {
            if p.pieces[i].kind == P::ColOpen {
                let (a, e) = column(&p.pieces, i);
                w[i] = self.sub_width(p, &w, i + 1, a).max(self.sub_width(p, &w, a + 1, e));
            }
        }
        (w, kids)
    }

    /// Раскладка обёртки `c` блочных детей строчного бокса в контексте строк `ctx`; без `width` —
    /// замер ширины по содержимому.
    fn block_in_inline(
        &mut self,
        c: usize,
        width: Option<(f32, RunMode)>,
        available: AvailableSpace,
        parent: Size<Option<f32>>,
        ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let (axis, run_mode) = match width {
            Some((_, mode)) => (RequestedAxis::Both, mode),
            None => (RequestedAxis::Horizontal, RunMode::ComputeSize),
        };
        self.compute_node(
            NodeId::from(c),
            LayoutInput {
                known_dimensions: Size {
                    width: width.map(|(w, _)| w),
                    height: None,
                },
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                parent_size: parent,
                available_space: Size {
                    width: available,
                    height: AvailableSpace::MaxContent,
                },
                sizing_mode: SizingMode::InherentSize,
                axis,
                run_mode,
                vertical_margins_are_collapsible: Line::TRUE,
            },
            ctx,
        )
    }

    /// Ширина отрезков `s..e` одной строкой без висячих пробелов в конце.
    fn sub_width(&self, p: &Prepared, w: &[LayoutUnit], s: usize, e: usize) -> LayoutUnit {
        if s == e {
            return ZERO;
        }
        let sh = self.shape(p, w, Span {
            start: s,
            end: e,
            forced: false,
            indent: ZERO,
        });
        sh.total - sh.hang
    }

    /// Подстрока колонки ruby `s..e` в колонке ширины `width` (Blink `ApplyRubyAlign`,
    /// `ApplyLeftAndRightExpansion`). `align` — выравнивание подстроки: у базы всегда
    /// `Justify` (`space-around`), у аннотации — по `text-align` `rt`; `cap` — предел отступа
    /// аннотации.
    fn sub_line(
        &self,
        p: &Prepared,
        w: &[LayoutUnit],
        (s, e): (usize, usize),
        width: LayoutUnit,
        (align, cap): (Align, Option<LayoutUnit>),
        rtl: bool,
    ) -> SubLine {
        let mut sh = self.shape(p, w, Span {
            start: s,
            end: e,
            forced: false,
            indent: ZERO,
        });
        let len = e - s;
        let mut out = SubLine {
            lead: vec![ZERO; len],
            trail: vec![ZERO; len],
            grown: vec![false; len],
            pre: ZERO,
            sh: Shaped {
                w: Vec::new(),
                removed: Vec::new(),
                hanging: Vec::new(),
                inner: Vec::new(),
                total: ZERO,
                hang: ZERO,
            },
        };
        let space = width - (sh.total - sh.hang);
        if space > ZERO {
            let (lead, trail) = match align {
                Align::Justify => {
                    let items: Vec<(usize, Vec<char>)> = (0..len)
                        .filter(|&k| !sh.removed[k] && !sh.hanging[k] && !sh.inner[k])
                        .filter_map(|k| {
                            let pc = &p.pieces[s + k];
                            match pc.kind {
                                P::Word | P::Space | P::Tab => {
                                    Some((k, p.text[pc.start..pc.end].to_vec()))
                                }
                                P::Atomic | P::ColOpen => Some((k, vec![ORC])),
                                _ => None,
                            }
                        })
                        .collect();
                    let opps = ruby::opportunities(&items);
                    let (inset, each) = ruby::ruby_spacing(space, opps.len(), cap);
                    for (&(k, _), d) in opps.iter().zip(each) {
                        sh.w[k] += d;
                        out.grown[k] = true;
                    }
                    (inset, inset)
                }
                // По краю — всё место с другой стороны, по центру — по половине.
                a => {
                    let d = align_offset(a, rtl, space);
                    (d, if d == ZERO || d == space { space - d } else { d })
                }
            };
            // Растяжимые: текст с глифами, атомарные и вложенные колонки; без них сдвигается
            // начало подстроки.
            let expandable: Vec<usize> = (0..len)
                .filter(|&k| !sh.inner[k])
                .filter(|&k| {
                    let pc = &p.pieces[s + k];
                    match pc.kind {
                        P::Word | P::Space | P::Tab => !sh.removed[k] && pc.end > pc.start,
                        P::Atomic | P::ColOpen => true,
                        _ => false,
                    }
                })
                .collect();
            match (expandable.first(), expandable.last()) {
                (Some(&f), Some(&l)) => {
                    sh.w[f] += lead;
                    out.lead[f] = lead;
                    sh.w[l] += trail;
                    out.trail[l] = trail;
                    out.grown[f] |= lead > ZERO;
                    out.grown[l] |= trail > ZERO;
                }
                _ => out.pre = lead,
            }
        }
        out.sh = sh;
        out
    }

    /// Подъём и спуск em-бокса текста `pc`.
    fn normalized_em(&self, pc: &Piece) -> Option<(LayoutUnit, LayoutUnit)> {
        let cs = self.cs(pc.node);
        ruby::normalized_em(pc.metrics.font, convert::font_size(cs), self.measure.em_ascent(cs))
    }

    /// Em-бокс отрезка строки со сдвигом `shift` (Blink `ComputeEmHeight`): у текста — по шрифту,
    /// у атомарного — бокс с полями; у остальных — пусто.
    fn em_height(
        &self,
        pc: &Piece,
        child: Option<&Child>,
        removed: bool,
        shift: LayoutUnit,
    ) -> Height {
        match pc.kind {
            P::Word | P::Space | P::Tab if !removed => {
                ruby::text_em(pc.metrics.font, self.normalized_em(pc), shift)
            }
            P::Atomic => child
                .filter(|c| c.out.size.width > 0.0)
                .map(|c| (c.ascent - shift, c.descent + shift)),
            _ => None,
        }
    }

    /// Собственная ширина содержимого: `min-content` — при разрыве везде, где можно,
    /// `max-content` — только принудительном; плавающие — как у Taffy.
    /// Отступ строк — `text-indent` с процентом от нуля.
    fn intrinsic(&mut self, n: usize, p: &Prepared, mode: AvailableSpace) -> f32 {
        let (w, _) = self.size_pieces(p, mode, Size::NONE, RunMode::ComputeSize);
        let min = mode == AvailableSpace::MinContent;
        let mut best = ZERO;
        let indent = |first, forced| self.line_indent(n, p, first, forced, ZERO);
        for s in break_lines(&p.pieces, &w, min.then_some(ZERO), min, &indent, &Measured { tree: self, p }) {
            let sh = self.shape(p, &w, s);
            let mut line = sh.total - sh.hang;
            for (pc, &wi) in p.pieces[s.start..s.end].iter().zip(&w[s.start..s.end]) {
                if pc.kind == P::Float {
                    if min {
                        best = best.max(wi);
                    } else {
                        line += wi;
                    }
                }
            }
            best = best.max(line);
        }
        // С отрицательными отступом или интервалами min-content бывает шире (inline_node.cc:2339).
        let wider = !min && (TextIndent::of(self.cs(n)).is_some() || p.pieces.iter().any(|pc| pc.tight));
        let best = best.to_f32();
        if wider { best.max(self.intrinsic(n, p, AvailableSpace::MinContent)) } else { best }
    }

    /// Раскладка корня строчного контекста `n` — как листа Taffy (`compute_leaf_layout`) с
    /// содержимым из строк. Строки обходят плавающие контекста блочного форматирования
    /// `block_ctx`; без него корень — свой контекст (плавающие входят в высоту).
    pub fn ifc(
        &mut self,
        n: usize,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        match block_ctx {
            Some(ctx) => self.ifc_in(n, inputs, ctx, false),
            None => {
                let mut bfc = BlockFormattingContext::new();
                self.ifc_in(n, inputs, &mut bfc.root_block_context(), true)
            }
        }
    }

    fn ifc_in(
        &mut self,
        n: usize,
        inputs: LayoutInput,
        ctx: &mut BlockContext<'_>,
        bfc: bool,
    ) -> LayoutOutput {
        let LayoutInput {
            known_dimensions: known,
            parent_size,
            available_space,
            sizing_mode,
            run_mode,
            ..
        } = inputs;
        let s = &self.nodes[n].style;
        let padding = s.padding.resolve_or_zero(parent_size.width, resolve);
        let border = s.border.resolve_or_zero(parent_size.width, resolve);
        let pb_sum = (padding + border).sum_axes();
        let adjust = if s.box_sizing == BoxSizing::ContentBox {
            pb_sum
        } else {
            Size::ZERO
        };
        let (node_size, min, max, aspect) = match sizing_mode {
            SizingMode::ContentSize => (known, Size::NONE, Size::NONE, None),
            SizingMode::InherentSize => {
                let r = s.aspect_ratio;
                let size = s
                    .size
                    .maybe_resolve(parent_size, resolve)
                    .maybe_apply_aspect_ratio(r)
                    .maybe_add(adjust);
                let min = s
                    .min_size
                    .maybe_resolve(parent_size, resolve)
                    .maybe_apply_aspect_ratio(r)
                    .maybe_add(adjust);
                let max = s
                    .max_size
                    .maybe_resolve(parent_size, resolve)
                    .maybe_add(adjust);
                (known.or(size), min, max, r)
            }
        };
        let rtl = s.direction == Direction::Rtl;
        let scroll = s.overflow.x.is_scroll_container() || s.overflow.y.is_scroll_container();
        let bar = s.overflow.transpose().map(|o| {
            if o == Overflow::Scroll {
                s.scrollbar_width
            } else {
                0.0
            }
        });
        let gutter = Rect {
            left: if rtl { bar.x } else { 0.0 },
            right: if rtl { 0.0 } else { bar.x },
            top: 0.0,
            bottom: bar.y,
        };
        let inset = padding + border + gutter;
        let (inset_h, inset_v) = (inset.left + inset.right, inset.top + inset.bottom);
        let prevent = !s.is_block()
            || scroll
            || s.position.is_out_of_flow()
            || s.contain().establishes_independent_formatting_context()
            || padding.top > 0.0
            || padding.bottom > 0.0
            || border.top > 0.0
            || border.bottom > 0.0
            || node_size.height.is_some_and(|h| h > 0.0)
            || min.height.is_some_and(|h| h > 0.0);
        let justify_items = s.justify_items;
        // Края корня, с которыми схлопываются поля блоков в строках (как у Taffy
        // `own_margins_collapse_with_children`).
        let joined = s.is_block()
            && !bfc
            && !scroll
            && !s.position.is_out_of_flow()
            && !s.contain().establishes_independent_formatting_context();
        let collapse = inputs.vertical_margins_are_collapsible;
        let own_start = joined && collapse.start && padding.top == 0.0 && border.top == 0.0;
        let own_end = joined
            && collapse.end
            && padding.bottom == 0.0
            && border.bottom == 0.0
            && node_size.height.is_none();
        if run_mode == RunMode::ComputeSize
            && prevent
            && let Size {
                width: Some(width),
                height: Some(height),
            } = node_size
        {
            let size = Size { width, height }
                .maybe_clamp(min, max)
                .maybe_max(pb_sum.map(Some));
            return LayoutOutput {
                size,
                ..LayoutOutput::HIDDEN
            };
        }

        let p = self.prepared(n);
        let outer_w = match node_size.width {
            Some(w) => w.maybe_clamp(min.width, max.width),
            None => {
                let content = match available_space.width {
                    AvailableSpace::Definite(av) => {
                        let avail = av.maybe_clamp(min.width, max.width) - inset_h;
                        let min_c = self.intrinsic(n, &p, AvailableSpace::MinContent);
                        let max_c = self.intrinsic(n, &p, AvailableSpace::MaxContent);
                        max_c.min(min_c.max(avail))
                    }
                    mode => self.intrinsic(n, &p, mode),
                };
                (content + inset_h).maybe_clamp(min.width, max.width)
            }
        }
        .max(pb_sum.width);
        // Нужна только ширина: строки не разбиваются (как короткий путь Taffy
        // `compute_block_layout`; Blink `ComputeMinMaxSizes` строк не раскладывает).
        if run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal {
            return LayoutOutput::from_outer_size(Size {
                width: outer_w,
                height: 0.0,
            });
        }
        crate::counts::add(|c| c.line_layouts += 1);
        let cw = (outer_w - inset_h).max(0.0);
        let inner_h = node_size
            .height
            .map(|h| (h.maybe_clamp(min.height, max.height) - inset_v).max(0.0));
        let ps = Size {
            width: Some(cw),
            height: inner_h,
        };
        let (w, mut kids) =
            self.size_pieces(&p, AvailableSpace::Definite(cw), ps, RunMode::PerformLayout);
        let cwu = unit(cw);
        if bfc {
            ctx.set_width(outer_w);
        }
        ctx.apply_content_box_inset([inset.left, inset.right]);

        let quirks = self.tree.quirks_mode() != QuirksMode::NoQuirks;
        let (align, align_last) = {
            let cs = self.cs(n);
            let a = convert::text_align(cs);
            let last = convert::text_align_last(cs).unwrap_or(if a == Align::Justify {
                Align::Start
            } else {
                a
            });
            (a, last)
        };
        let perform = run_mode == RunMode::PerformLayout;
        if perform {
            self.nodes[n].lines.clear();
            for &b in &p.boxes {
                self.nodes[b].fragments.clear();
                self.nodes[b].opaque.clear();
            }
            // Отрезки текстовых узлов строятся заново; элементы узла в тексте контекста подряд.
            let mut k = 0;
            while k < p.pieces.len() {
                let node = p.pieces[k].node;
                let mut e = k + 1;
                while e < p.pieces.len() && p.pieces[e].node == node {
                    e += 1;
                }
                if matches!(self.nodes[node].kind, Kind::Text { .. }) {
                    self.nodes[node].fragments.clear();
                    let mut own = p.pieces[k..e].iter().filter(|pc| !pc.generated);
                    let first = own.next();
                    let base = first.map_or(0, |pc| pc.start);
                    let end = own.next_back().or(first).map_or(0, |pc| pc.end);
                    let generated: Vec<usize> = p.pieces[k..e]
                        .iter()
                        .filter(|pc| pc.generated && pc.start >= base && pc.start < end)
                        .flat_map(|pc| pc.start..pc.end)
                        .collect();
                    let text = (base..end)
                        .filter(|t| !generated.contains(t))
                        .map(|t| p.text[t])
                        .collect();
                    self.runs.insert(
                        node,
                        NodeRuns {
                            text,
                            runs: Vec::new(),
                            lines: Vec::new(),
                            base,
                            generated,
                        },
                    );
                }
                k = e;
            }
        }
        let (cl, ct) = (unit(inset.left), unit(inset.top));
        // Переводит прямоугольник от рамки корня в координаты от начала прокрутки (как у Taffy).
        let to_origin = |r: Rect<f32>| -> Rect<f32> {
            let (left, right) = if rtl {
                let o = outer_w - border.right;
                (o - r.right, o - r.left)
            } else {
                (r.left - border.left, r.right - border.left)
            };
            Rect {
                left,
                right,
                top: r.top - border.top,
                bottom: r.bottom - border.top,
            }
        };
        let rect = |x: LayoutUnit, y: LayoutUnit, w: LayoutUnit, h: LayoutUnit| Rect {
            left: x.to_f32(),
            right: (x + w).to_f32(),
            top: y.to_f32(),
            bottom: (y + h).to_f32(),
        };
        let mut overflow = Rect::ZERO;
        let mut stack: Vec<OpenBox> = Vec::new();
        let mut line_top = ZERO;
        // Контекст с ruby (Blink `InlineNode::HasRuby`) и место под аннотации над строкой
        // (`BlockStartAnnotationSpace`): у первой строки — `padding-top` корня.
        let has_ruby = p.pieces.iter().any(|pc| pc.kind == P::ColOpen);
        let mut ann_space = unit(padding.top);
        let (mut first_baseline, mut last_baseline) = (None, None);
        let mut candidates = OofCandidates::new();
        // Плавающие строк: место поля в координатах от рамки корня.
        let mut float_at: Vec<Option<Point<f32>>> = vec![None; p.pieces.len()];
        // Самый нижний верх плавающего строк.
        let mut float_top = f32::NEG_INFINITY;
        // Места текущей строки: есть, пока она переразбивается.
        let mut places: Option<Opportunities> = None;
        let mut gap = ZERO;
        let wraps = convert::wraps(self.cs(n));
        // Начало и ширина строки от края содержимого; без плавающих рядом — вся ширина.
        let line_slot = |s: &ContentSlot| match s.segment_id {
            Some(_) => (unit(s.x) - cl, unit(s.width)),
            None => (ZERO, cwu),
        };
        // Поля блоков в строках: набор под последним содержимым, набор верхнего края корня и
        // есть ли уже содержимое между ним и верхом корня; `solid` — был блок, через который
        // поля не схлопываются.
        let mut strut = CollapsibleMarginSet::ZERO;
        let mut top_margin = CollapsibleMarginSet::ZERO;
        let mut at_start = true;
        let mut solid = false;
        let mut start = 0;
        // Прошлая строка кончилась принудительным разрывом (`previous_line_had_forced_break_`).
        let mut after_break = false;
        loop {
            // Строка блока (Blink `InlineLayoutAlgorithm::PlaceBlockInInline`):
            // плавающие обходит содержимое блока, не строка.
            if let Some(pc) = p.pieces.get(start).filter(|pc| pc.kind == P::Block) {
                let c = pc.node;
                let at = ct.to_f32() + line_top.to_f32() + strut.resolve();
                let mut sub =
                    ctx.sub_context(at, [inset.left, outer_w - cw - inset.left]);
                let mut out = self.block_in_inline(
                    c,
                    Some((cw, run_mode)),
                    AvailableSpace::Definite(cw),
                    ps,
                    Some(&mut sub),
                );
                let floats = sub.floated_content_height_contribution();
                let (top, bottom) = (out.top_margin, out.bottom_margin);
                // Поля у верхнего края корня — снаружи него.
                let gap = if at_start && own_start {
                    ZERO
                } else {
                    unit(strut.collapse_with_set(top).resolve())
                };
                let y = line_top + gap;
                let height = unit(out.size.height);
                ctx.add_child_floated_content_height_contribution((ct + y).to_f32() + floats);
                let rel = stack.last().map_or(PhysicalOffset::default(), |o| o.rel);
                let location = Point {
                    x: (cl + rel.left).to_f32(),
                    y: (ct + y + rel.top).to_f32(),
                };
                let size = out.size;
                let origin = Point {
                    x: if rtl {
                        outer_w - (location.x + size.width) - border.right
                    } else {
                        location.x - border.left
                    },
                    y: location.y - border.top,
                };
                let content = out.scrollable_overflow_rect;
                overflow = unite(
                    overflow,
                    overflow_contribution(origin, size, content, &self.nodes[c].style, scroll),
                );
                if perform {
                    let mut own = out.oof_candidates.take();
                    own.translate(location);
                    candidates.append(&mut own);
                    let layout = Layout {
                        order: start as u32,
                        location,
                        size,
                        scrollable_overflow_rect: content,
                        scrollbar_size: Size::ZERO,
                        border: Rect::ZERO,
                        padding: Rect::ZERO,
                        margin: Rect::ZERO,
                    };
                    self.set_unrounded_layout(NodeId::from(c), &layout);
                    // `InlineLayoutStateStack::OnBlockInInline`: фрагмент каждого открытого
                    // бокса — высотой блока и во всю строку.
                    for o in &stack {
                        let node = &mut self.nodes[o.node];
                        node.opaque.push(node.fragments.len());
                        node.fragments.push(PhysicalRect {
                            offset: PhysicalOffset {
                                left: cl + o.rel.left,
                                top: ct + y + o.rel.top,
                            },
                            size: PhysicalSize { width: cwu, height },
                        });
                    }
                }
                let through = out.margins_can_collapse_through;
                if at_start {
                    top_margin = top_margin.collapse_with_set(top);
                    if through {
                        top_margin = top_margin.collapse_with_set(bottom);
                    }
                }
                if through {
                    strut = strut.collapse_with_set(top).collapse_with_set(bottom);
                } else {
                    at_start = false;
                    solid = true;
                    line_top = y + height;
                    strut = bottom;
                    let baseline = |b: f32| y + unit(b);
                    if let Some(b) = out.baselines.first {
                        first_baseline.get_or_insert(baseline(b));
                    }
                    if let Some(b) = out.baselines.last.or(out.baselines.first) {
                        last_baseline = Some(baseline(b));
                    }
                }
                ann_space = ZERO;
                after_break = true;
                start += 1;
                if start >= p.pieces.len() {
                    break;
                }
                continue;
            }
            // Поле блока над строкой: пустая строка места не занимает и его не отделяет.
            if places.is_none() {
                gap = if at_start && own_start {
                    ZERO
                } else {
                    unit(strut.resolve())
                };
                line_top += gap;
            }
            // Место строки между плавающими (Blink `LayoutOpportunity`): если содержимое не
            // помещается рядом с плавающими по ширине или высоте, строка опускается к следующему.
            // Плавающие в начале строки — до поиска места строки (Blink `PositionLeadingFloats`).
            for (i, pc) in p.pieces.iter().enumerate().skip(start) {
                match pc.kind {
                    P::Float if float_at[i].is_none() => {
                        let c = kids[i].as_ref().expect("плавающий бокс размещён");
                        let style = &self.nodes[pc.node].style;
                        let at = place_float(ctx, c, style, (ct + line_top).to_f32());
                        float_top = float_top.max(at.y);
                        float_at[i] = Some(at);
                    }
                    P::Float | P::Oof => {}
                    P::Open | P::Close if w[i] == ZERO => {}
                    P::Space if pc.collapsible_space() => {}
                    P::Zwsp if pc.generated => {}
                    _ => break,
                }
            }
            let indent = self.line_indent(n, &p, start == 0, after_break, cwu);
            // Верх строки и место под аннотации до выбора места: с ними строка начинается заново,
            // если места не хватило по высоте.
            let (top, ann_before) = (line_top, ann_space);
            let band = |ctx: &BlockContext<'_>, after: Option<usize>| -> Band {
                let mut slot = ctx.find_content_slot((ct + top).to_f32(), Clear::None, after);
                // Ниже всех плавающих.
                if slot.segment_id.is_none()
                    && after.is_some()
                    && let Some(bottom) = ctx.cleared_threshold(Clear::Both)
                {
                    slot.y = slot.y.max(bottom);
                }
                let (x, width) = line_slot(&slot);
                Band {
                    segment: slot.segment_id,
                    y: unit(slot.y) - ct,
                    x,
                    right: x + width,
                }
            };
            let bands = places.get_or_insert_with(Opportunities::new);
            let place = loop {
                let place = bands.next(&|after| band(ctx, after));
                if place.width >= cwu || !wraps {
                    break place;
                }
                let run = Measured { tree: self, p: &p };
                let dry = next_line(
                    &p.pieces,
                    &w,
                    (start, indent),
                    Some(place.width),
                    false,
                    &run,
                    &mut |_, _, _| None,
                );
                let sh = self.shape(&p, &w, dry);
                if sh.total - sh.hang <= place.width {
                    break place;
                }
                if place.height.is_some() {
                    bands.narrower();
                }
            };
            line_top = line_top.max(place.y);
            let y_line = (ct + line_top).to_f32();
            // Плавающий в строке размещается сразу, если помещается в остаток строки и его не
            // опускают `clear`, отложенные до него и плавающие, начатые ниже (Blink
            // `ShouldPushFloatAfterLine`); иначе — после строки. Место с нижним краем кончается
            // началом плавающего, поэтому в отвергнутой по высоте строке размещённых нет.
            let mut deferred: Vec<usize> = Vec::new();
            let mut floated = false;
            let span = {
                let kids = &kids;
                let nodes = &self.nodes;
                let float_at = &mut float_at;
                let float_top = &mut float_top;
                let deferred = &mut deferred;
                let floated = &mut floated;
                let ctx = &mut *ctx;
                let run = Measured { tree: self, p: &p };
                next_line(
                    &p.pieces,
                    &w,
                    (start, indent),
                    Some(place.width),
                    false,
                    &run,
                    &mut |i, used, limit| {
                        if float_at[i].is_some() || deferred.contains(&i) {
                            return None;
                        }
                        let style = &nodes[p.pieces[i].node].style;
                        let cleared = ctx
                            .cleared_threshold(style.clear)
                            .is_some_and(|t| t > y_line);
                        if !deferred.is_empty()
                            || cleared
                            || used + w[i] > limit
                            || place.height.is_some()
                            || *float_top > y_line
                            || !*floated && bands.starts_below(&|after| band(ctx, after), line_top)
                        {
                            deferred.push(i);
                            return None;
                        }
                        let c = kids[i].as_ref().expect("плавающий бокс размещён");
                        let at = place_float(ctx, c, style, y_line);
                        *float_top = float_top.max(at.y);
                        float_at[i] = Some(at);
                        *floated = true;
                        Some(line_slot(&ctx.find_content_slot(y_line, Clear::None, None)).1)
                    },
                )
            };
            deferred.retain(|&i| i < span.end);
            let (lx, lw) = if floated {
                line_slot(&ctx.find_content_slot(y_line, Clear::None, None))
            } else {
                (place.x, place.width)
            };
            let pieces = &p.pieces[span.start..span.end];
            let mut sh = self.shape(&p, &w, span);
            let last = span.forced || span.end >= p.pieces.len();
            let mut a = if last { align_last } else { align };
            let free = lw - (sh.total - sh.hang);
            if a == Align::Justify && !justify(&p.pieces, span, &mut sh, free) {
                a = Align::Start;
            }
            let justified = a == Align::Justify;
            // Отступ сдвигает только строку LTR; у RTL он лишь входит в её ширину
            // (inline_layout_algorithm.cc:481).
            let x0 = lx
                + align_offset(a, rtl, lw - (sh.total - sh.hang))
                + if rtl { ZERO } else { indent };

            // Высота строки и сдвиги `vertical-align` (Blink `InlineLayoutStateStack`). Слоты
            // строки: боксы, продолженные с прошлой строки, затем отрезки. В режиме quirks нет
            // «strut»: метрики бокса — после текста в нём или у тега с полями, рамками,
            // отступами; на каждой строке заново (Blink `OnBeginPlaceItems`: `ResetTextMetrics`).
            let m0 = stack.len();
            let mut ls = LineStack {
                st: Vec::with_capacity(m0 + 1),
                shift: vec![ZERO; m0 + pieces.len()],
                items: vec![false; m0 + pieces.len()],
            };
            // Blink `LogicalLineBuilder`: у `display: list-item` в quirks strut на каждой строке.
            let list_item = crate::pseudo_box::list_item(self.cs(n)).is_some();
            ls.push(p.root, Va::Baseline, 0, !quirks || list_item);
            for (j, o) in stack.iter().enumerate() {
                let pc = &p.pieces[o.piece];
                ls.push(pc.metrics, pc.va, j, !quirks);
                ls.items[j] = w[o.piece] != ZERO;
            }
            // Колонки ruby строки; отрезки аннотаций — в своих строках над базой.
            let cols = Columns::of(pieces);
            // Подстроки колонок шириной колонки (`ruby-align`): ширины, схлопнутые и висячие
            // пробелы, растяжения отрезков; `pre` — сдвиг начала подстроки без растяжимых (у
            // `ColOpen` — базы, у `Annot` — аннотации).
            let len = pieces.len();
            let mut lead = vec![ZERO; len];
            let mut trail = vec![ZERO; len];
            let mut grown = vec![false; len];
            let mut pre = vec![ZERO; len];
            for col in &cols.list {
                let o = span.start + col.open;
                let rcs = self.cs(pieces[col.annot + 1].node);
                // `rt` с начальным `text-align` или `justify` — `space-around`
                // (`LineInfo::GetTextAlign`).
                let ralign = match convert::text_align(rcs) {
                    Align::Start | Align::Justify => Align::Justify,
                    a => a,
                };
                let cap = LayoutUnit::from_f32(2.0 * convert::font_size(rcs));
                let parts = [
                    (col.open + 1, col.annot, (Align::Justify, None)),
                    (col.annot + 1, col.close, (ralign, Some(cap))),
                ];
                for (s, e, al) in parts {
                    let sub = self.sub_line(&p, &w, (span.start + s, span.start + e), w[o], al, rtl);
                    for k in s..e {
                        sh.w[k] = sub.sh.w[k - s];
                        sh.removed[k] = sub.sh.removed[k - s];
                        sh.hanging[k] = sub.sh.hanging[k - s];
                        lead[k] = sub.lead[k - s];
                        trail[k] = sub.trail[k - s];
                        grown[k] = sub.grown[k - s];
                    }
                    pre[s - 1] = sub.pre;
                }
            }
            let mut nonempty = false;
            for (k, pc) in pieces.iter().enumerate() {
                if cols.line[k].is_some() {
                    continue;
                }
                let i = span.start + k;
                let atomic = kids[i].as_ref().map(|c| (c.ascent, c.descent));
                nonempty |= stack_piece(
                    &mut ls,
                    pc,
                    m0 + k,
                    w[i] != ZERO,
                    atomic,
                    sh.removed[k],
                    quirks,
                );
            }
            for b in (0..ls.st.len()).rev() {
                ls.end_box(b, m0 + pieces.len());
            }
            // Строка с аннотациями имеет метрики текста корня и в режиме quirks (Blink
            // `EnsureTextMetrics` при непустом `RubyColumnList`).
            if !cols.list.is_empty() {
                ls.st.truncate(1);
                ls.ensure_text();
            }
            let (asc, desc) = ls.st[0].metrics.unwrap_or((ZERO, ZERO));
            let mut shift = ls.shift;
            let height = if nonempty { asc + desc } else { ZERO };
            // Колонки ruby: у каждой свой стек аннотации; строки аннотаций — над базой
            // ([`Columns::place`]).
            let mut annotation_ascent = None;
            if !cols.list.is_empty() {
                let mut base = (ZERO, ZERO);
                let mut ann: Vec<(LayoutUnit, LayoutUnit)> = Vec::new();
                let mut ann_shift: Vec<Vec<LayoutUnit>> = Vec::new();
                for (c, col) in cols.list.iter().enumerate() {
                    let rt = &pieces[col.annot + 1];
                    // Em-бокс базы — у колонок без вложенных в базу (`MaybeRecordBaseIndexes`).
                    let first = col.level[..] == [1];
                    for k in (col.open + 1..col.annot).filter(|&k| first && cols.line[k].is_none()) {
                        let i = span.start + k;
                        let (pc, d) = (&pieces[k], shift[m0 + k]);
                        let em = self.em_height(pc, kids[i].as_ref(), sh.removed[k], d);
                        base = ruby::unite(base, em);
                    }
                    let n_ann = col.close - col.annot + 1;
                    let mut st = LineStack {
                        st: Vec::new(),
                        shift: vec![ZERO; n_ann],
                        items: vec![false; n_ann],
                    };
                    st.push(rt.metrics, Va::Baseline, 0, !quirks);
                    let own = || (col.annot + 1..col.close).filter(|&k| cols.line[k] == Some(c));
                    for k in own() {
                        let (i, pc) = (span.start + k, &pieces[k]);
                        let atomic = kids[i].as_ref().map(|c| (c.ascent, c.descent));
                        stack_piece(
                            &mut st,
                            pc,
                            k - col.annot,
                            w[i] != ZERO,
                            atomic,
                            sh.removed[k],
                            quirks,
                        );
                    }
                    for j in (0..st.st.len()).rev() {
                        st.end_box(j, n_ann);
                    }
                    let mut em = (ZERO, ZERO);
                    for k in own() {
                        let d = st.shift[k - col.annot];
                        let kid = kids[span.start + k].as_ref();
                        em = ruby::unite(em, self.em_height(&pieces[k], kid, sh.removed[k], d));
                    }
                    ann.push(em);
                    ann_shift.push(st.shift);
                }
                if base.0 + base.1 == ZERO {
                    base = (asc, desc);
                }
                let (at, ascent) = cols.place(base.0, &ann);
                for (c, (col, s)) in cols.list.iter().zip(ann_shift).enumerate() {
                    for (k, d) in (col.annot..=col.close).zip(s) {
                        if cols.line[k] == Some(c) {
                            shift[m0 + k] = at[c] + d;
                        }
                    }
                }
                annotation_ascent = Some(ascent);
            }
            // Место над строкой под аннотации (Blink `ComputeAnnotationOverflow`,
            // `SetAnnotationOverflow`): в контексте с ruby строка опускается на выступ
            // содержимого и аннотаций над ней за вычетом места, оставленного под предыдущей
            // строкой (у первой — `padding-top` корня).
            let mut adj = ZERO;
            if has_ruby && nonempty {
                let line_h = asc + desc;
                let (mut over, mut under) = (asc, asc);
                for (k, pc) in pieces.iter().enumerate() {
                    if cols.line[k].is_some() || sh.removed[k] {
                        continue;
                    }
                    let (o, u) = match pc.kind {
                        P::Word | P::Space | P::Tab => {
                            let f = pc.metrics.font;
                            ruby::text_over_under(f, self.normalized_em(pc), asc + shift[m0 + k] - f.ascent)
                        }
                        // Низ атомарного — высота его em-бокса, как у Blink.
                        P::Atomic => {
                            let c = kids[span.start + k].as_ref().expect("бокс размещён");
                            (asc + shift[m0 + k] - c.ascent, c.ascent + c.descent)
                        }
                        _ => continue,
                    };
                    over = over.min(o);
                    under = under.max(u);
                }
                let has_over = annotation_ascent.is_some_and(|a| a != ZERO);
                if let Some(a) = annotation_ascent.filter(|_| has_over) {
                    over = over.min(asc - a);
                }
                let fs = LayoutUnit::from_f32(convert::font_size(self.cs(n)));
                if under - over < fs {
                    let half = ((line_h - fs) / 2).clamp_negative_to_zero();
                    over = half;
                    under = line_h - half;
                }
                if over < ZERO && !has_over {
                    over = ZERO;
                }
                under = under.min(line_h);
                adj = (-over).clamp_negative_to_zero();
                if adj > ZERO && ann_space > ZERO {
                    adj = (adj - ann_space).clamp_negative_to_zero();
                }
                ann_space = (line_h - under).clamp_negative_to_zero();
            } else if !nonempty {
                ann_space = ZERO;
            }
            // Строка выше места между плавающими — следующее место, строка разбивается заново.
            if place.height.is_some_and(|h| adj + height > h) {
                (line_top, ann_space) = (top, ann_before);
                continue;
            }
            places = None;
            line_top += adj;
            // Отложенные плавающие — под строкой.
            for &i in &deferred {
                let c = kids[i].as_ref().expect("плавающий бокс размещён");
                let style = &self.nodes[p.pieces[i].node].style;
                let at = place_float(ctx, c, style, (ct + line_top + height).to_f32());
                float_top = float_top.max(at.y);
                float_at[i] = Some(at);
            }
            let baseline = line_top + asc;
            if nonempty {
                first_baseline.get_or_insert(baseline);
                last_baseline = Some(baseline);
            }

            // Размещение отрезков слева направо.
            // Фрагмент бокса в пустой строке — нулевой высоты от её верха (Blink
            // `InlineLayoutStateStack::AddBoxFragmentPlaceholder`).
            let fragment = |o: &OpenBox, right: LayoutUnit, this: &Self| -> PhysicalRect {
                let (top, height) = if nonempty {
                    let [_, b, pd] = this.edges(o.node, Some(cw));
                    let f = p.pieces[o.piece].metrics.font;
                    (
                        baseline + shift[o.slot] - f.ascent - unit(b.top + pd.top),
                        f.ascent + f.descent + unit(b.top + pd.top + b.bottom + pd.bottom),
                    )
                } else {
                    (line_top, ZERO)
                };
                PhysicalRect {
                    offset: PhysicalOffset {
                        left: cl + o.left + o.rel.left,
                        top: ct + top + o.rel.top,
                    },
                    size: PhysicalSize {
                        width: (right - o.left).clamp_negative_to_zero(),
                        height,
                    },
                }
            };
            let mut frags: Vec<(usize, PhysicalRect)> = Vec::new();
            // Рамки аннотаций у боксов без своего фрагмента.
            let mut inner: Vec<(usize, PhysicalRect)> = Vec::new();
            // Отрезки текстовых узлов в строке (Blink `LayoutText::AbsoluteQuads`): подряд идущие
            // отрезки одного узла — один прямоугольник.
            let mut texts: Vec<(usize, PhysicalRect)> = Vec::new();
            // Отрезки текста для отрисовки: узел и `Run` с диапазоном в тексте контекста.
            let mut runs: Vec<(usize, Run)> = Vec::new();
            let mut run_open = false;
            let mut lines: Vec<(usize, LineBoxes)> = Vec::new();
            let mut open_text: Option<OpenText> = None;
            let mut x = x0;
            for (j, o) in stack.iter_mut().enumerate() {
                o.left = x0;
                o.slot = j;
            }
            let mut seen_content = false;
            // Начало открытых колонок ruby (база и аннотация — от него) и конец их места в строке.
            let mut open_cols: Vec<(LayoutUnit, LayoutUnit)> = Vec::new();
            for (k, pc) in pieces.iter().enumerate() {
                let i = span.start + k;
                let mut wi = sh.w[k];
                match pc.kind {
                    P::ColOpen => {
                        open_cols.push((x + lead[k], x + wi));
                        wi = lead[k] + pre[k];
                    }
                    P::Annot => x = open_cols.last().expect("открытая колонка").0 + pre[k],
                    P::ColClose => x = open_cols.pop().expect("открытая колонка").1,
                    _ => {}
                }
                let rel = stack.last().map_or(PhysicalOffset::default(), |o| o.rel);
                let y = baseline + shift[m0 + k];
                match pc.kind {
                    P::Open => {
                        let [m, ..] = self.edges(pc.node, Some(cw));
                        let own = relative_offset(&self.nodes[pc.node].style, ps, rtl);
                        stack.push(OpenBox {
                            node: pc.node,
                            piece: i,
                            slot: m0 + k,
                            left: x + unit(m.left),
                            rel: rel + own,
                        });
                    }
                    P::Close => {
                        if let Some(o) = stack.pop() {
                            let [m, ..] = self.edges(pc.node, Some(cw));
                            let f = fragment(&o, x + wi - unit(m.right), self);
                            frags.push((o.node, f));
                            // Рамки такого бокса — рамки содержимого (Blink `CulledInlineTraversal`)
                            // вместе с аннотациями вложенных ruby; своя аннотация у ruby не в счёт
                            // (`IsInChildRubyText`).
                            if self.ruby_role(o.node) == Some(convert::Ruby::Text) {
                                let mut child = o.node;
                                for up in stack.iter().rev() {
                                    if !p.culled.get(up.piece).is_some_and(|&c| c) {
                                        break;
                                    }
                                    let own = self.ruby_role(up.node) == Some(convert::Ruby::Container)
                                        && self.ruby_role(child) == Some(convert::Ruby::Text);
                                    if !own {
                                        inner.push((up.node, f));
                                    }
                                    child = up.node;
                                }
                            }
                        }
                    }
                    P::Word | P::Space | P::Tab if wi > ZERO => {
                        let f = pc.metrics.font;
                        let r = rect(
                            cl + x + rel.left,
                            ct + y - f.ascent + rel.top,
                            wi,
                            f.ascent + f.descent,
                        );
                        overflow = unite(overflow, to_origin(r));
                    }
                    P::Atomic | P::Float => {
                        let c = kids[i].as_mut().expect("бокс размещён");
                        let style = &self.nodes[pc.node].style;
                        let own = relative_offset(style, ps, rtl);
                        let (x_box, y_box) = if pc.kind == P::Atomic {
                            (
                                cl + x + lead[k] + unit(c.margin.left) + rel.left + own.left,
                                ct + y - c.ascent + unit(c.margin.top) + rel.top + own.top,
                            )
                        } else {
                            let at = float_at[i].expect("плавающий размещён");
                            (
                                unit(at.x + c.margin.left) + own.left,
                                unit(at.y + c.margin.top) + own.top,
                            )
                        };
                        let location = Point {
                            x: x_box.to_f32(),
                            y: y_box.to_f32(),
                        };
                        let size = c.out.size;
                        let origin_x = if rtl {
                            outer_w - (location.x + size.width) - border.right
                        } else {
                            location.x - border.left
                        };
                        overflow = unite(
                            overflow,
                            overflow_contribution(
                                Point {
                                    x: origin_x,
                                    y: location.y - border.top,
                                },
                                size,
                                c.out.scrollable_overflow_rect,
                                style,
                                scroll,
                            ),
                        );
                        if perform {
                            let layout = Layout {
                                order: i as u32,
                                location,
                                size,
                                scrollable_overflow_rect: c.out.scrollable_overflow_rect,
                                scrollbar_size: Size {
                                    width: if style.overflow.y == Overflow::Scroll {
                                        style.scrollbar_width
                                    } else {
                                        0.0
                                    },
                                    height: if style.overflow.x == Overflow::Scroll {
                                        style.scrollbar_width
                                    } else {
                                        0.0
                                    },
                                },
                                border: style.border.resolve_or_zero(Some(cw), resolve),
                                padding: style.padding.resolve_or_zero(Some(cw), resolve),
                                margin: c.margin,
                            };
                            let mut own = c.out.oof_candidates.take();
                            own.translate(location);
                            candidates.append(&mut own);
                            self.set_unrounded_layout(NodeId::from(pc.node), &layout);
                        }
                    }
                    P::Oof => {
                        let style = &self.nodes[pc.node].style;
                        let annotation = cols.line[k].is_some();
                        let static_position = if annotation || convert::original_inline(self.cs(pc.node)) {
                            // Строчный по исходному `display`: точка на месте в строке. В
                            // аннотации — любой и на её базовой линии: `PlaceOutOfFlowObjects`
                            // двигает только боксы основной строки.
                            let edge = if rtl {
                                AxisStaticEdge::End
                            } else {
                                AxisStaticEdge::Start
                            };
                            Point {
                                x: AxisStaticPosition::from_edge((cl + x).to_f32(), edge),
                                y: AxisStaticPosition::from_edge(
                                    (ct + if annotation { y } else { line_top }).to_f32(),
                                    AxisStaticEdge::Start,
                                ),
                            }
                        } else {
                            // Блочный: под строкой, если перед ним в строке есть содержимое.
                            let y = ct + line_top + if seen_content { height } else { ZERO };
                            let dir = style.direction;
                            let root_dir = if rtl { Direction::Rtl } else { Direction::Ltr };
                            let justify = style
                                .justify_self
                                .unwrap_or(justify_items)
                                .resolve_self_relative(dir, root_dir, true);
                            let align = style
                                .align_self
                                .unwrap_or(AlignItems::NORMAL)
                                .resolve_self_relative(dir, root_dir, false);
                            let area = Line {
                                start: cl.to_f32(),
                                end: cl.to_f32() + cw,
                            };
                            let y = y.to_f32();
                            Point {
                                x: AxisStaticPosition::from_alignment(justify, area, rtl),
                                y: AxisStaticPosition::from_alignment(
                                    align,
                                    Line { start: y, end: y },
                                    false,
                                ),
                            }
                        };
                        if perform {
                            candidates.push(OofCandidate {
                                node: NodeId::from(pc.node),
                                order: i as u32,
                                position: style.position,
                                static_position,
                            });
                        }
                    }
                    _ => {}
                }
                // Отрезки текста узла (и нулевой ширины: шрифта нет — бокс текста есть). У `br`
                // — фрагмент разрыва нулевой ширины (Blink `LogicalLineBuilder::PlaceControlItem`:
                // `text_top`, `text_height` бокса).
                if perform
                    && !sh.removed[k]
                    && !pc.generated
                    && match self.nodes[pc.node].kind {
                        Kind::Text { .. } => matches!(pc.kind, P::Word | P::Space | P::Tab),
                        Kind::Break { wbr: false, .. } => pc.kind == P::Forced,
                        _ => false,
                    }
                {
                    let f = pc.metrics.font;
                    let tr = PhysicalRect {
                        offset: PhysicalOffset {
                            left: cl + x + rel.left,
                            top: ct + y - f.ascent + rel.top,
                        },
                        size: PhysicalSize {
                            width: wi,
                            height: f.ascent + f.descent,
                        },
                    };
                    match texts.last_mut() {
                        Some((n, t)) if *n == pc.node && t.offset.top == tr.offset.top => {
                            t.size.width = tr.offset.left + tr.size.width - t.offset.left;
                        }
                        _ => texts.push((pc.node, tr)),
                    }
                }
                let drawn = runs.len();
                if perform {
                    let draws = matches!(pc.kind, P::Word | P::Space)
                        && !sh.removed[k]
                        && !sh.hanging[k]
                        && !pc.generated
                        && !(justified && pc.kind == P::Space && !sh.inner[k])
                        && matches!(self.nodes[pc.node].kind, Kind::Text { .. });
                    // Растянутый `ruby-align` отрезок — свой: глифы сдвинуты на расширение слева.
                    // Первый пробел контекста уже по замеру отрезка ([`Self::range_width`]), а не по
                    // интервалам стиля: глифы за ним — свой отрезок.
                    let first_space = pc.start == 0 && pc.kind == P::Space && !p.keeps_spaces;
                    let joins = draws && !grown[k] && !first_space;
                    match runs.last_mut() {
                        Some((n, r))
                            if joins && run_open && *n == pc.node && r.end as usize == pc.start =>
                        {
                            r.end = pc.end as u32;
                            r.width += wi;
                        }
                        _ if draws => runs.push((
                            pc.node,
                            Run {
                                start: pc.start as u32,
                                end: pc.end as u32,
                                x: cl + x + lead[k] + rel.left,
                                baseline: ct + y + rel.top,
                                width: wi - lead[k] - trail[k],
                            },
                        )),
                        _ => {}
                    }
                    run_open = joins;
                }
                // Края линий `text-decoration` и боксы, от которых они отсчитываются.
                if perform && self.nodes[pc.node].lined && !sh.removed[k] {
                    // Под табуляцией линии нет (`TextFragmentPainter::Paint`, `IsFlowControl`).
                    let text = matches!(pc.kind, P::Word | P::Space)
                        && !sh.hanging[k]
                        && !pc.generated
                        && matches!(self.nodes[pc.node].kind, Kind::Text { .. });
                    let left = cl + x + rel.left;
                    let prev = open_text.take().filter(|t| text && t.node == pc.node);
                    if text {
                        let run = runs[drawn..].last().map(|(_, r)| *r);
                        if let Some(r) = run {
                            let joined = prev.is_some_and(|t| t.drawn);
                            if joined && let Some((_, l)) = lines.last_mut() {
                                l.joined[1] = true;
                            }
                            let from = prev.filter(|t| !t.drawn).map_or(left, |t| t.left);
                            lines.push((
                                pc.node,
                                LineBoxes {
                                    start: r.start,
                                    edges: (from - r.x, left + wi - r.x),
                                    joined: [joined, false],
                                    root: (cl + x0 - r.x, ct + baseline - r.baseline),
                                    boxes: stack
                                        .iter()
                                        .filter(|o| crate::text_decoration::decorates(self.cs(o.node)))
                                        .map(|o| {
                                            // Рамка и поле слева — только у первого фрагмента.
                                            let inset = if o.piece < span.start {
                                                ZERO
                                            } else {
                                                let [_, b, pd] = self.edges(o.node, Some(cw));
                                                unit(b.left + pd.left)
                                            };
                                            (
                                                o.node,
                                                cl + o.left + o.rel.left + inset - r.x,
                                                ct + baseline + shift[o.slot] + o.rel.top - r.baseline,
                                            )
                                        })
                                        .collect(),
                                },
                            ));
                        } else if prev.is_some_and(|t| t.drawn)
                            && let Some((_, l)) = lines.last_mut()
                        {
                            l.edges.1 += wi;
                        }
                        open_text = Some(OpenText {
                            node: pc.node,
                            left: prev.map_or(left, |t| t.left),
                            drawn: run.is_some() || prev.is_some_and(|t| t.drawn),
                        });
                    }
                }
                seen_content |= pc.content() && !sh.removed[k];
                x += wi;
            }
            let end_x = x - sh.hang;
            for o in stack.iter().rev() {
                frags.push((o.node, fragment(o, end_x, self)));
            }
            for (_, f) in &frags {
                let r = rect(f.offset.left, f.offset.top, f.size.width, f.size.height);
                overflow = unite(overflow, to_origin(r));
            }
            if perform {
                // Порядок фрагментов бокса — по строкам.
                frags.append(&mut inner);
                frags.sort_by_key(|(node, _)| *node);
                for (node, f) in frags.into_iter().chain(texts) {
                    self.nodes[node].fragments.push(f);
                }
                for (node, r) in runs {
                    let nr = self.runs.get_mut(&node).expect("текст узла собран");
                    let (start, end) = (nr.offset(r.start as usize), nr.offset(r.end as usize));
                    nr.runs.push(Run { start, end, ..r });
                }
                for (node, l) in lines {
                    let nr = self.runs.get_mut(&node).expect("текст узла собран");
                    let start = nr.offset(l.start as usize);
                    nr.lines.push(LineBoxes { start, ..l });
                }
            }
            if nonempty {
                overflow = unite(
                    overflow,
                    to_origin(rect(cl + lx, ct + line_top, lw, height)),
                );
                if perform && self.in_multicol > 0 {
                    self.nodes[n].lines.push((ct + line_top, height));
                }
            }
            if nonempty {
                at_start = false;
                strut = CollapsibleMarginSet::ZERO;
            } else {
                line_top -= gap;
            }
            line_top += height;
            after_break = span.forced;
            start = span.end;
            if start >= p.pieces.len() {
                break;
            }
        }
        if perform {
            for &b in &p.boxes {
                self.set_unrounded_layout(NodeId::from(b), &Layout::with_order(0));
            }
        }

        // Нижнее поле последнего блока — внутри корня, если не схлопывается с его краем.
        let tail = if own_end || at_start && own_start {
            ZERO
        } else {
            unit(strut.resolve())
        };
        let empty = line_top == ZERO && !solid;
        let mut content_h = line_top + tail;
        if scroll && tail > ZERO {
            overflow.bottom = overflow.bottom.max((ct + content_h).to_f32() - border.top);
        }
        if bfc {
            let floats = ctx.floated_content_height_contribution();
            if floats.is_finite() {
                content_h = content_h.max(unit(floats) - ct);
            }
        }
        let content_h = content_h.to_f32();
        let height = node_size
            .height
            .unwrap_or(content_h + inset_v)
            .maybe_clamp(min.height, max.height);
        let height = height
            .max(aspect.map_or(0.0, |r| outer_w / r))
            .max(pb_sum.height);
        let size = Size {
            width: outer_w,
            height,
        };
        if scroll {
            overflow.right += if rtl { padding.left } else { padding.right };
            overflow.bottom += padding.bottom;
        }
        let ct = ct.to_f32();
        LayoutOutput {
            size,
            scrollable_overflow_rect: overflow,
            baselines: Baselines {
                first: first_baseline.map(|b: LayoutUnit| ct + b.to_f32()),
                last: last_baseline.map(|b: LayoutUnit| ct + b.to_f32()),
            },
            top_margin: if own_start {
                top_margin
            } else {
                CollapsibleMarginSet::ZERO
            },
            // `min-height`, заданная высотой корня, отделяет поле последнего блока от его края.
            bottom_margin: if own_end && !min.height.is_some_and(|h| h > 0.0 && h >= height) {
                strut
            } else {
                CollapsibleMarginSet::ZERO
            },
            margins_can_collapse_through: !prevent && size.height == 0.0 && empty,
            oof_candidates: candidates,
            oof_positioning_area: Some(OofPositioningArea {
                size: Size {
                    width: outer_w - border.left - border.right - gutter.left - gutter.right,
                    height: height - border.top - border.bottom - gutter.bottom,
                },
                offset: Point {
                    x: border.left + gutter.left,
                    y: border.top,
                },
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(parts: &[(&str, WhiteSpace, bool)]) -> String {
        let mut b = Builder::default();
        for (k, (s, collapse, wrap)) in parts.iter().enumerate() {
            let chars: Vec<char> = s.chars().collect();
            let flags = Flags {
                wrap: *wrap,
                collapse: *collapse,
            };
            b.append_text(&chars, k, flags, false);
        }
        b.remove_trailing_space_if_exists();
        b.text.iter().collect()
    }

    #[test]
    fn collapses_like_blink() {
        let c = WhiteSpace::Collapse;
        assert_eq!(build(&[("  a \n\t b  ", c, true)]), "a b");
        assert_eq!(build(&[("a ", c, true), (" b", c, true)]), "a b");
        assert_eq!(build(&[("a\u{200B}\nb", c, true)]), "a\u{200B}b");
        assert_eq!(build(&[("a \u{200B}b", c, true)]), "a \u{200B}b");
        // Пробел после `nowrap` перед `wrap` — возможность разрыва.
        assert_eq!(build(&[("a ", c, false), (" b", c, true)]), "a \u{200B}b");
    }

    #[test]
    fn preserves_by_mode() {
        assert_eq!(
            build(&[(" a  b\n c ", WhiteSpace::Preserve, false)]),
            " a  b\n c "
        );
        // `pre-wrap`: после сохранённых пробелов в начале строки — возможность разрыва.
        assert_eq!(build(&[("  a", WhiteSpace::Preserve, true)]), "  \u{200B}a");
        // `pre-line`: пробелы у перевода строки удаляются.
        assert_eq!(
            build(&[(" a  \n  b ", WhiteSpace::PreserveBreaks, true)]),
            "a\nb"
        );
    }

    #[test]
    fn break_opportunities() {
        let t: Vec<char> = "ab cd-ef (g) h/i 1/2 a\u{00A0}b".chars().collect();
        let at = |s: &str| {
            let i = t.iter().collect::<String>().find(s).unwrap();
            t.iter().take(i).count()
        };
        assert!(can_break(&t, at("cd"), false));
        assert!(!can_break(&t, at("d-"), false));
        assert!(can_break(&t, at("ef"), false));
        assert!(!can_break(&t, at("g)"), false));
        assert!(!can_break(&t, at(") "), false));
        // Таблица Blink: внутри адресов после `/` разрыва нет.
        assert!(!can_break(&t, at("i "), false));
        assert!(!can_break(&t, at("2 "), false));
        let shy: Vec<char> = "ab\u{00AD}cd\u{00AD} \u{00AD})".chars().collect();
        assert!(can_break(&shy, 3, false));
        // Перед пробелом и закрывающей пунктуацией разрыва нет.
        assert!(!can_break(&shy, 6, false));
        assert!(!can_break(&shy, 8, false));
        assert!(!can_break(&t, at("\u{00A0}"), false));
        assert!(!can_break(&t, at("\u{00A0}") + 1, false));
    }

    #[test]
    fn text_align_offsets() {
        let s = LayoutUnit::from_int(10);
        assert_eq!(align_offset(Align::Start, false, s), ZERO);
        assert_eq!(align_offset(Align::Start, true, s), s);
        assert_eq!(
            align_offset(Align::Center, false, s),
            LayoutUnit::from_int(5)
        );
        assert_eq!(align_offset(Align::Right, false, -s), ZERO);
        assert_eq!(align_offset(Align::Right, true, -s), -s);
        assert_eq!(align_offset(Align::Center, true, -s), -s);
    }

    #[test]
    fn tab_stops() {
        let px = LayoutUnit::from_int;
        let stop = TabStop::Every { step: 80.0, min: 5.0 };
        assert_eq!(stop.width(ZERO), px(80));
        assert_eq!(stop.width(px(30)), px(50));
        // До следующей позиции меньше половины пробела — ещё одна.
        assert_eq!(stop.width(px(78)), px(82));
        // Позиция левее начала строки (отрицательный отступ).
        assert_eq!(stop.width(px(-30)), px(30));
        // Вторая табуляция подряд — ровно шаг, даже если он меньше половины пробела.
        let small = TabStop::Every { step: 3.0, min: 5.0 };
        assert_eq!(small.width(ZERO), px(6));
        assert_eq!(small.following().width(ZERO), px(3));
        assert_eq!(TabStop::Fixed(-2.0).width(ZERO), ZERO);
    }
}
