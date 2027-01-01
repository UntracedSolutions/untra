// Copyright 2018 The Chromium Authors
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
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/editing/
//   element_inner_text.cc (порядок шагов сборщика, обязательные переводы строк, select/option).

//! `innerText`/`outerText` (HTML «rendered text collection steps», «rendered text fragment»).
//! Боксы выводятся из вычисленного стиля (`style::computed_style`) и правил Blink
//! `LayoutObjectIsNeeded`/`CanHaveChildren`; отображаемый текст узла — схлопывание пробелов и
//! `text-transform` в строчном контексте (Blink `InlineItemsBuilder`, упрощённо). Упрощения —
//! в `SPEC.md`, «innerText».

pub(crate) mod text_iterator;

use crate::node::{self, Node, NodeKind, dom_err, next_in_tree};
use crate::style::computed_style;
use crate::tree;
use html5ever::ns;
use std::sync::Arc;
use untra_css::{PropertyId as P, Sep, Value, ValueId as K};
use untra_js::{Fallible, Gc, Scope};
use untra_style::ComputedStyle;

type Style = Arc<ComputedStyle>;

fn ident(s: &ComputedStyle, p: P) -> Option<K> {
    match s.get(p) {
        Some(Value::Ident(k)) => Some(*k),
        _ => None,
    }
}

/// Слова `display`: одно слово или список через пробел.
fn words(s: &ComputedStyle) -> Vec<K> {
    match s.get(P::Display) {
        Some(Value::Ident(k)) => vec![*k],
        Some(Value::List(Sep::Space, items)) => items
            .iter()
            .filter_map(|i| match i {
                Value::Ident(k) => Some(*k),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `Character::IsCollapsibleSpace`.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\n' | '\t' | '\r')
}

/// Вид бокса элемента (аналог вида `LayoutObject`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Bx {
    /// Строчный бокс (`LayoutInline`).
    Inline,
    /// Атомарный строчный: `inline-block`, `inline-flex`, `inline-table`, заменяемый строчный.
    Atomic,
    Block,
    Caption,
    Cell,
    Row,
    Section,
    Column,
}

/// Вид родительского бокса для детей.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Par {
    Flow,
    /// flex/grid: дети блокифицируются.
    Flex,
    Table,
    Section,
    Row,
    Column,
}

/// Контекст SVG: вне SVG, контейнер SVG (текст не отображается), текстовый элемент SVG.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Svg {
    Html,
    Container,
    Text,
}

/// Что родитель даёт детям.
#[derive(Clone)]
struct Ctx {
    /// Дети могут получить бокс (родитель с боксом и `CanHaveChildren`, или `display: contents`).
    rendered: bool,
    par: Par,
    svg: Svg,
    /// Стиль, по которому отображаются текстовые дети.
    style: Option<Style>,
}

enum Class {
    NoBox,
    Contents(Style),
    /// Бокс, стиль, вынесен ли из потока (`float`, `position: absolute/fixed`).
    Box(Bx, Style, bool),
}

enum Disp {
    None,
    Contents,
    Box(Bx),
}

fn display(w: &[K]) -> Disp {
    let has = |k: K| w.contains(&k);
    if w.is_empty() {
        return Disp::Box(Bx::Inline);
    }
    if has(K::None) {
        return Disp::None;
    }
    if has(K::Contents) {
        return Disp::Contents;
    }
    let bx = if has(K::TableCell) {
        Bx::Cell
    } else if has(K::TableRow) {
        Bx::Row
    } else if has(K::TableRowGroup) || has(K::TableHeaderGroup) || has(K::TableFooterGroup) {
        Bx::Section
    } else if has(K::TableColumn) || has(K::TableColumnGroup) {
        Bx::Column
    } else if has(K::TableCaption) {
        Bx::Caption
    } else if has(K::InlineBlock)
        || has(K::InlineFlex)
        || has(K::WebkitInlineFlex)
        || has(K::InlineGrid)
        || has(K::InlineTable)
        || has(K::WebkitInlineBox)
        || w == [K::Math]
    {
        Bx::Atomic
    } else if has(K::Inline) {
        let atomic = has(K::FlowRoot) || has(K::Flex) || has(K::Grid) || has(K::Table) || has(K::Math);
        if atomic { Bx::Atomic } else { Bx::Inline }
    } else if w == [K::Ruby] || w == [K::RubyText] {
        Bx::Inline
    } else {
        Bx::Block
    };
    Disp::Box(bx)
}

/// Вид родителя для детей бокса.
fn par_of(w: &[K], bx: Bx) -> Par {
    let has = |k: K| w.contains(&k);
    match bx {
        Bx::Section => Par::Section,
        Bx::Row => Par::Row,
        Bx::Column => Par::Column,
        _ if has(K::Flex) || has(K::InlineFlex) || has(K::WebkitFlex) || has(K::WebkitInlineFlex) => Par::Flex,
        _ if has(K::Grid) || has(K::InlineGrid) => Par::Flex,
        _ if has(K::Table) || has(K::InlineTable) => Par::Table,
        _ => Par::Flow,
    }
}

fn html_local(n: &Node) -> Option<&str> {
    n.qual_name().filter(|q| q.ns == ns!(html)).map(|q| &*q.local)
}

/// Заменяемые и «блочные по природе» элементы: строчный бокс у них атомарный (Blink создаёт
/// для них `LayoutBlock`/`LayoutReplaced` при любом `display`).
fn atomic_element(local: &str) -> bool {
    matches!(
        local,
        "img" | "input" | "textarea" | "select" | "button" | "canvas" | "video" | "audio" | "iframe"
            | "frame" | "embed" | "object" | "meter" | "progress" | "fieldset"
    )
}

/// Элементы, дети которых боксов не получают (заменяемые, `br`, `wbr`, теневые деревья UA).
pub(crate) fn leaf_element(local: &str) -> bool {
    matches!(
        local,
        "img" | "input" | "textarea" | "select" | "canvas" | "video" | "audio" | "iframe" | "frame"
            | "embed" | "object" | "meter" | "progress" | "br" | "wbr"
    )
}

/// Бокс элемента (Blink `Element::LayoutObjectIsNeeded` и `StyleAdjuster`: корень, flex/grid и
/// вынесенные блокифицируются).
fn classify<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, ctx: &Ctx, root: bool) -> Class {
    if !ctx.rendered {
        return Class::NoBox;
    }
    let Some(q) = n.qual_name() else { return Class::NoBox };
    let svg_el = q.ns == ns!(svg);
    let local = &*q.local;
    let allowed = match ctx.svg {
        Svg::Html => true,
        Svg::Container => svg_el && !matches!(local, "tspan" | "textPath"),
        Svg::Text => svg_el && matches!(local, "tspan" | "textPath" | "a"),
    };
    if !allowed {
        return Class::NoBox;
    }
    if q.ns == ns!(html) {
        let needed = match local {
            // `HTMLNoScriptElement::LayoutObjectIsNeeded`: сценарии выполняются — бокса нет.
            "noscript" => {
                let window = crate::node::doc_of(cx, n).and_then(|d| crate::node::execution_window(cx, d));
                !crate::frames::can_execute_scripts(cx, window)
            }
            "input" => !n.attribute(cx, "type").is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
            // `HTMLMediaElement::LayoutObjectIsNeeded`: у `audio` — только с элементами управления.
            "audio" => n.attribute(cx, "controls").is_some(),
            _ => true,
        };
        if !needed {
            return Class::NoBox;
        }
    }
    let Some(view) = computed_style(cx, n) else { return Class::NoBox };
    let st = view.style().clone();
    let mut bx = match display(&words(&st)) {
        Disp::None => return Class::NoBox,
        Disp::Contents if !root => return Class::Contents(st),
        Disp::Contents => Bx::Block,
        Disp::Box(b) => b,
    };
    if svg_el && ctx.svg != Svg::Html {
        // `LayoutSVGText` — блок, остальное внутри SVG строчным контекстом не участвует.
        return Class::Box(if local == "text" { Bx::Block } else { Bx::Inline }, st, false);
    }
    if bx == Bx::Inline
        && ((q.ns == ns!(html) && atomic_element(local))
            || (svg_el && local == "svg")
            || (q.ns == ns!(mathml) && local == "math"))
    {
        bx = Bx::Atomic;
    }
    let abs = matches!(ident(&st, P::Position), Some(K::Absolute | K::Fixed));
    let float = !matches!(ident(&st, P::Float), None | Some(K::None));
    let oof = abs || (float && ctx.par != Par::Flex);
    if (oof || root || ctx.par == Par::Flex) && bx != Bx::Caption {
        bx = Bx::Block;
    }
    Class::Box(bx, st, oof)
}

fn child_svg(n: Gc<'_, Node>, svg: Svg) -> Svg {
    match n.qual_name() {
        Some(q) if q.ns == ns!(svg) => match &*q.local {
            "foreignObject" => Svg::Html,
            "text" => Svg::Text,
            _ if svg == Svg::Text => Svg::Text,
            _ => Svg::Container,
        },
        _ => svg,
    }
}

fn child_ctx(n: Gc<'_, Node>, class: &Class, ctx: &Ctx) -> Ctx {
    match class {
        Class::NoBox => Ctx { rendered: false, ..ctx.clone() },
        Class::Contents(st) => Ctx { svg: child_svg(n, ctx.svg), style: Some(st.clone()), ..ctx.clone() },
        Class::Box(bx, st, _) => Ctx {
            rendered: !html_local(&n).is_some_and(leaf_element),
            par: par_of(&words(st), *bx),
            svg: child_svg(n, ctx.svg),
            style: Some(st.clone()),
        },
    }
}

fn visible(st: &ComputedStyle) -> bool {
    !matches!(ident(st, P::Visibility), Some(K::Hidden | K::Collapse))
}

/// `content-visibility: hidden` у бокса с вложенным содержимым (Blink display lock).
fn locks(bx: Bx, st: &ComputedStyle) -> bool {
    bx != Bx::Inline && ident(st, P::ContentVisibility) == Some(K::Hidden)
}

/// Текст без бокса: пустой, в контейнере SVG, пробельный в таблице или flex/grid (Blink
/// `Text::TextLayoutObjectIsNeeded`, `CanHaveWhitespaceChildren`).
fn text_has_box(data: &str, ctx: &Ctx) -> bool {
    ctx.rendered
        && ctx.svg != Svg::Container
        && !data.is_empty()
        && !(data.chars().all(is_space) && ctx.par != Par::Flow)
}

/// Первый ребёнок `summary` у `details` (слот summary теневого дерева Blink).
fn first_summary<'s>(cx: &mut Scope<'s, '_>, details: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut c = details.first_child(cx);
    while let Some(n) = c {
        if n.is_html_element("summary") {
            return Some(n);
        }
        c = n.next_sibling(cx);
    }
    None
}

/// Следующий узел в прямом порядке внутри `root` без детей `n`.
fn next_skip<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = n;
    loop {
        if Gc::ptr_eq(cur, root) {
            return None;
        }
        if let Some(s) = cur.next_sibling(cx) {
            return Some(s);
        }
        cur = cur.parent(cx)?;
    }
}

/// Строчный язык турецкой группы (`lang` ближайшего предка): особые `i`/`I`.
fn turkic<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    let mut cur = Some(n);
    while let Some(e) = cur {
        if e.is_element()
            && let Some(l) = e.attribute(cx, "lang")
        {
            let l = l.to_ascii_lowercase();
            let primary = l.split('-').next().unwrap_or("");
            return matches!(primary, "tr" | "az");
        }
        cur = e.parent(cx);
    }
    false
}

/// Режим пробелов (`white-space-collapse`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ws {
    Collapse,
    Breaks,
    Preserve,
}

/// Стиль текста, назначенного слоту: объект раскладки текста — ребёнок слота в плоском дереве
/// (Blink `LayoutText::Style` — стиль родительского бокса, `LayoutTreeBuilderTraversal::Parent`),
/// а не DOM-родитель; обход `innerText` — по DOM (`element_inner_text.cc`). Не назначенный — `None`.
pub(crate) fn assigned_style<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, Node>) -> Option<Style> {
    let flat = crate::flat_tree::parent(cx, t).filter(|p| p.is_element())?;
    if t.parent(cx).is_some_and(|p| Gc::ptr_eq(p, flat)) {
        return None;
    }
    computed_style(cx, flat).map(|v| v.style().clone())
}

fn ws(st: &ComputedStyle) -> Ws {
    match ident(st, P::WhiteSpaceCollapse) {
        Some(K::Preserve | K::BreakSpaces) => Ws::Preserve,
        Some(K::PreserveBreaks) => Ws::Breaks,
        _ => Ws::Collapse,
    }
}

/// Последний значимый для схлопывания элемент строчного контекста.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Last {
    /// Начало строки (контекста или после принудительного разрыва): пробел не нужен.
    Start,
    /// Схлопываемый пробел в конце текста с этим номером.
    Space(usize),
    /// Непробельное содержимое (символ, сохранённый пробел, атомарный бокс).
    Solid,
}

struct Ifc {
    last: Last,
    /// Символ перед следующим текстом (для `capitalize`).
    prev: char,
}

impl Ifc {
    fn new() -> Ifc {
        Ifc { last: Last::Start, prev: ' ' }
    }
}

/// Элементы результата (Blink `ElementInnerTextCollector::Result`).
enum Tok {
    Text(usize),
    Str(String),
    Newline,
    Tab,
    /// Обязательный перевод строки (1 или 2).
    Req(usize),
}

struct Walk<'s> {
    target: Gc<'s, Node>,
    /// Отображаемый текст текстовых узлов с боксом, в порядке дерева.
    texts: Vec<String>,
    toks: Vec<Tok>,
    /// Стек строчных контекстов (вложенные блоки и атомарные боксы).
    ifc: Vec<Ifc>,
    /// Номер первого текста цели; `None` — цель ещё не пройдена.
    first: Option<usize>,
    /// Цель пройдена целиком.
    past: bool,
    done: bool,
    /// Для `text_iterator`: текстовые узлы с боксом по порядку `texts` и номера символов их
    /// исходного текста (после `text-transform`), попавшие в отображаемый.
    src: Option<Vec<Source>>,
}

/// Текстовый узел и номера символов исходного текста, оставшиеся в отображаемом.
type Source = (untra_js::Root<Node>, Vec<usize>);

impl<'s> Walk<'s> {
    fn cur(&mut self) -> &mut Ifc {
        self.ifc.last_mut().expect("стек строчных контекстов не пуст")
    }

    /// Удаление конечного схлопываемого пробела перед разрывом или концом контекста.
    fn trim(&mut self) {
        if let Last::Space(i) = self.cur().last {
            self.texts[i].pop();
        }
        self.cur().last = Last::Start;
    }

    fn enter(&mut self) {
        self.ifc.push(Ifc::new());
    }

    fn leave(&mut self) {
        self.trim();
        self.ifc.pop();
    }

    /// Блочная граница в текущем контексте.
    fn boundary(&mut self) {
        self.trim();
        self.cur().prev = ' ';
    }

    fn text(&mut self, s: &str, mode: Ws) -> usize {
        let i = self.texts.len();
        self.texts.push(String::new());
        for (j, c) in s.chars().enumerate() {
            let before = self.texts[i].len();
            if mode == Ws::Preserve {
                self.texts[i].push(c);
                self.cur().last = if c == '\n' { Last::Start } else { Last::Solid };
            } else if c == '\n' && mode == Ws::Breaks {
                self.trim();
                self.texts[i].push('\n');
            } else if is_space(c) {
                if self.cur().last == Last::Solid {
                    self.texts[i].push(' ');
                    self.cur().last = Last::Space(i);
                }
            } else {
                self.texts[i].push(c);
                self.cur().last = Last::Solid;
            }
            if let Some((_, kept)) = self.src.as_mut().and_then(|v| v.get_mut(i)) {
                // `preserve-breaks`: перевод строки снимает пробел перед собой.
                if c == '\n' && mode == Ws::Breaks && self.texts[i].len() == before {
                    kept.pop();
                }
                if self.texts[i].len() > before || (c == '\n' && mode == Ws::Breaks) {
                    kept.push(j);
                }
            }
        }
        if let Some(c) = s.chars().last() {
            self.cur().prev = c;
        }
        i
    }

    /// Цель пройдена и её конечный пробел уже решён: дальше обходить незачем.
    fn settle(&mut self) {
        if !self.past {
            return;
        }
        if let Some(first) = self.first {
            self.done = !self.ifc.iter().any(|f| matches!(f.last, Last::Space(i) if i >= first));
        }
    }

    fn children(&mut self, cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, ctx: &Ctx, emit: bool) {
        // `details`: первый `summary` — в своём слоте, остальное — в блочном слоте содержимого,
        // закрытом `content-visibility: hidden` (Blink `HTMLDetailsElement`).
        let details = ctx.rendered && parent.is_html_element("details");
        let summary = if details { first_summary(cx, parent) } else { None };
        let open = details && parent.attribute(cx, "open").is_some();
        let slot_ctx = Ctx { par: Par::Flow, ..ctx.clone() };
        let mut in_slot = false;
        let mut c = parent.first_child(cx);
        while let Some(n) = c {
            if self.done {
                break;
            }
            c = n.next_sibling(cx);
            if details {
                let is_summary = summary.is_some_and(|s| Gc::ptr_eq(s, n));
                if is_summary == in_slot {
                    if in_slot {
                        self.leave();
                    }
                    self.boundary();
                    if !in_slot {
                        self.enter();
                    }
                    in_slot = !in_slot;
                }
                if in_slot {
                    if open {
                        self.node(cx, n, &slot_ctx, emit);
                    }
                    continue;
                }
            }
            self.node(cx, n, ctx, emit);
        }
        if in_slot {
            self.leave();
            self.boundary();
        }
    }

    fn node(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, ctx: &Ctx, emit: bool) {
        if n.is_text() {
            let data = n.data(cx);
            let assigned;
            let ctx = match assigned_style(cx, n) {
                Some(style) => {
                    assigned = Ctx { style: Some(style), ..ctx.clone() };
                    &assigned
                }
                None => ctx,
            };
            if !text_has_box(&data, ctx) {
                return;
            }
            let Some(st) = ctx.style.clone() else { return };
            let s = match ident(&st, P::TextTransform) {
                Some(tt @ (K::Uppercase | K::Lowercase | K::Capitalize)) => {
                    let tr = turkic(cx, n);
                    let prev = self.cur().prev;
                    untra_layout::text_transform::transform(&data, tt, tr, prev)
                }
                _ => data,
            };
            if let Some(v) = &mut self.src {
                v.push((untra_js::Root::new(n), Vec::new()));
            }
            let i = self.text(&s, ws(&st));
            if emit && visible(&st) {
                self.toks.push(Tok::Text(i));
            }
        } else if n.is_element() {
            let class = classify(cx, n, ctx, false);
            let sub = child_ctx(n, &class, ctx);
            let is_target = Gc::ptr_eq(n, self.target);
            if is_target {
                self.first = Some(self.texts.len());
            }
            match class {
                Class::NoBox => {}
                Class::Contents(_) => self.children(cx, n, &sub, emit || is_target),
                Class::Box(bx, st, oof) => self.boxed(cx, n, ctx, &sub, (bx, &st, oof), emit),
            }
            if is_target {
                self.past = true;
            }
        }
        self.settle();
    }

    fn boxed(
        &mut self,
        cx: &mut Scope<'s, '_>,
        n: Gc<'s, Node>,
        ctx: &Ctx,
        sub: &Ctx,
        (bx, st, oof): (Bx, &ComputedStyle, bool),
        emit: bool,
    ) {
        let is_target = Gc::ptr_eq(n, self.target);
        let br = n.is_html_element("br");
        let block = !matches!(bx, Bx::Inline | Bx::Atomic);
        // Раскладка: открытие бокса.
        if br {
            self.trim();
        } else if oof {
            self.enter();
        } else if block {
            self.boundary();
            self.enter();
        } else if bx == Bx::Atomic {
            self.enter();
        }
        let locked = locks(bx, st);
        let own = emit && !is_target && visible(st) && !locked;
        let kids = emit || is_target;
        let local = html_local(&n);
        if locked {
            // Содержимое скрыто целиком (Blink `LockedInclusiveAncestorPreventingPaint`).
        } else if (own || is_target) && local == Some("select") {
            self.select(cx, n);
        } else if (own || is_target) && local == Some("option") {
            self.option(cx, n);
            self.children(cx, n, sub, false);
        } else if !own {
            self.children(cx, n, sub, kids);
        } else if br {
            self.children(cx, n, sub, kids);
            self.toks.push(Tok::Newline);
        } else if bx == Bx::Cell {
            self.children(cx, n, sub, kids);
            if cell_has_next(cx, n, ctx) {
                self.toks.push(Tok::Tab);
            }
        } else if bx == Bx::Row {
            self.children(cx, n, sub, kids);
            if row_has_next(cx, n, ctx) {
                self.toks.push(Tok::Newline);
            }
        } else {
            let req = if local == Some("p") {
                2
            } else if block && bx != Bx::Section {
                1
            } else {
                0
            };
            self.toks.push(Tok::Req(req));
            self.children(cx, n, sub, kids);
            self.toks.push(Tok::Req(req));
        }
        // Раскладка: закрытие бокса.
        if br {
            self.cur().last = Last::Start;
        } else if oof {
            self.leave();
        } else if block {
            self.leave();
            self.boundary();
        } else if bx == Bx::Atomic {
            self.leave();
            self.cur().last = Last::Solid;
        }
    }

    fn option(&mut self, cx: &mut Scope<'s, '_>, opt: Gc<'s, Node>) {
        self.toks.push(Tok::Req(1));
        self.toks.push(Tok::Str(crate::forms::option_text(cx, opt)));
        self.toks.push(Tok::Req(1));
    }

    fn optgroup(&mut self, cx: &mut Scope<'s, '_>, group: Gc<'s, Node>) {
        self.toks.push(Tok::Req(1));
        let mut d = next_in_tree(cx, group, group);
        while let Some(x) = d {
            d = if x.is_html_element("option") {
                self.option(cx, x);
                next_skip(cx, x, group)
            } else if x.is_html_element("optgroup") {
                next_skip(cx, x, group)
            } else {
                next_in_tree(cx, x, group)
            };
        }
        self.toks.push(Tok::Req(1));
    }

    fn select(&mut self, cx: &mut Scope<'s, '_>, sel: Gc<'s, Node>) {
        let mut d = next_in_tree(cx, sel, sel);
        while let Some(x) = d {
            d = if x.is_html_element("option") {
                self.option(cx, x);
                next_skip(cx, x, sel)
            } else if x.is_html_element("optgroup") {
                self.optgroup(cx, x);
                next_skip(cx, x, sel)
            } else {
                next_in_tree(cx, x, sel)
            };
        }
    }

    /// Шаги 4–5 сборки: требуемые переводы строк по краям убираются, серии — максимум.
    fn finish(self) -> String {
        let mut out = String::new();
        let mut req = 0;
        for t in &self.toks {
            let s = match t {
                Tok::Req(n) => {
                    if !out.is_empty() {
                        req = req.max(*n);
                    }
                    continue;
                }
                Tok::Text(i) => self.texts[*i].as_str(),
                Tok::Str(s) => s.as_str(),
                Tok::Newline => "\n",
                Tok::Tab => "\t",
            };
            if s.is_empty() {
                continue;
            }
            out.extend(std::iter::repeat_n('\n', req));
            req = 0;
            out.push_str(s);
        }
        out
    }
}

/// Бокс соседа для правил таблиц: текст — строчный (пробельный не учитывается),
/// `display: contents` — по первому ребёнку с боксом.
fn sibling_box<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, ctx: &Ctx) -> Option<Bx> {
    if n.is_text() {
        let data = n.data(cx);
        return (text_has_box(&data, ctx) && !data.chars().all(is_space)).then_some(Bx::Inline);
    }
    if !n.is_element() {
        return None;
    }
    let class = classify(cx, n, ctx, false);
    match &class {
        Class::NoBox => None,
        Class::Box(bx, ..) => Some(*bx),
        Class::Contents(_) => {
            let sub = child_ctx(n, &class, ctx);
            let mut c = n.first_child(cx);
            while let Some(x) = c {
                if let Some(b) = sibling_box(cx, x, &sub) {
                    return Some(b);
                }
                c = x.next_sibling(cx);
            }
            None
        }
    }
}

/// У ячейки есть следующий бокс в той же строке (Blink `LayoutObject::NextSibling`):
/// в строке — любой, в таблице и секции — не начинающий новую строку, иначе — ячейка той же
/// анонимной таблицы.
fn cell_has_next<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, ctx: &Ctx) -> bool {
    let mut c = n.next_sibling(cx);
    while let Some(x) = c {
        if let Some(b) = sibling_box(cx, x, ctx) {
            return match ctx.par {
                Par::Row => true,
                Par::Table | Par::Section => !matches!(b, Bx::Row | Bx::Section | Bx::Column | Bx::Caption),
                _ => b == Bx::Cell,
            };
        }
        c = x.next_sibling(cx);
    }
    false
}

/// В секции есть строки.
fn has_rows<'s>(cx: &mut Scope<'s, '_>, section: Gc<'s, Node>, ctx: &Ctx) -> bool {
    let Class::Box(..) = classify(cx, section, ctx, false) else { return false };
    let sub = Ctx { rendered: true, par: Par::Section, svg: ctx.svg, style: None };
    let mut c = section.first_child(cx);
    while let Some(x) = c {
        if sibling_box(cx, x, &sub).is_some() {
            return true;
        }
        c = x.next_sibling(cx);
    }
    false
}

/// Есть ли после строки другая строка той же таблицы (Blink `ShouldEmitNewlineForTableRow`).
fn row_has_next<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, ctx: &Ctx) -> bool {
    fn scan<'s>(cx: &mut Scope<'s, '_>, from: Option<Gc<'s, Node>>, ctx: &Ctx) -> Option<bool> {
        let mut c = from;
        while let Some(x) = c {
            c = x.next_sibling(cx);
            let Some(b) = sibling_box(cx, x, ctx) else { continue };
            match b {
                Bx::Caption | Bx::Column => {}
                Bx::Section => {
                    if has_rows(cx, x, ctx) {
                        return Some(true);
                    }
                }
                Bx::Row | Bx::Cell => return Some(true),
                _ if matches!(ctx.par, Par::Table | Par::Section) => return Some(true),
                _ => return Some(false),
            }
        }
        None
    }
    let next = n.next_sibling(cx);
    if let Some(r) = scan(cx, next, ctx) {
        return r;
    }
    // Строка в секции: строки последующих секций той же таблицы.
    if ctx.par == Par::Section
        && let Some(section) = n.parent(cx)
    {
        let tctx = Ctx { rendered: true, par: Par::Table, svg: ctx.svg, style: None };
        let next = section.next_sibling(cx);
        return scan(cx, next, &tctx).unwrap_or(false);
    }
    false
}

/// Геттер `innerText` (HTML «innerText getter steps», Blink `ElementInnerTextCollector::RunOn`).
pub(crate) fn inner_text<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    // Цепочка предков-элементов до корневого; без документа над ней — не отображается.
    let mut chain = vec![el];
    let mut top = el.parent(cx);
    while let Some(p) = top.filter(|p| p.is_element()) {
        chain.push(p);
        top = p.parent(cx);
    }
    if !top.is_some_and(|t| t.is_document()) {
        return tree::descendant_text(cx, el);
    }
    // Спуск от корня: бокс каждого предка, ближайший предок-контейнер строчного контекста.
    let mut ctx = Ctx { rendered: true, par: Par::Flow, svg: Svg::Html, style: None };
    let mut start = (chain[chain.len() - 1], ctx.clone());
    let mut class = Class::NoBox;
    let mut parent: Option<Gc<'s, Node>> = None;
    for (k, &n) in chain.iter().enumerate().rev() {
        // Закрытый `details` скрывает всё, кроме первого `summary`.
        if let Some(p) = parent
            && ctx.rendered
            && p.is_html_element("details")
            && p.attribute(cx, "open").is_none()
            && !first_summary(cx, p).is_some_and(|s| Gc::ptr_eq(s, n))
        {
            return String::new();
        }
        class = classify(cx, n, &ctx, k == chain.len() - 1);
        let sub = child_ctx(n, &class, &ctx);
        if let Class::Box(bx, st, _) = &class {
            if locks(*bx, st) {
                return String::new();
            }
            if *bx != Bx::Inline {
                start = (n, sub.clone());
            }
        }
        ctx = sub;
        parent = Some(n);
    }
    if matches!(class, Class::NoBox) {
        return tree::descendant_text(cx, el);
    }
    let mut w = Walk { target: el, texts: Vec::new(), toks: Vec::new(), ifc: vec![Ifc::new()], first: None, past: false, done: false, src: None };
    let (root, rctx) = start;
    if Gc::ptr_eq(root, el) {
        // Цель — сама корень строчного контекста.
        w.first = Some(0);
        if el.is_html_element("select") {
            w.select(cx, el);
        } else if el.is_html_element("option") {
            w.option(cx, el);
        } else {
            w.children(cx, el, &rctx, true);
        }
    } else {
        w.children(cx, root, &rctx, false);
    }
    w.trim();
    w.finish()
}

/// HTML «rendered text fragment»: текст с `br` на месте CR, LF и CRLF.
fn text_fragment<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, text: &str) -> Gc<'s, Node> {
    let doc = node::doc_of(cx, el);
    let frag = Node::new_in(cx, doc, NodeKind::Fragment);
    let mut rest = text;
    loop {
        let i = rest.find(['\r', '\n']).unwrap_or(rest.len());
        if i > 0 {
            let t = Node::new_in(cx, doc, NodeKind::Text);
            t.set_data(cx, rest[..i].to_string());
            tree::insert_node(cx, frag, t, None, true);
        }
        if i == rest.len() {
            break;
        }
        if let Some(d) = doc {
            let br = crate::collections::html_el(cx, d, "br");
            tree::insert_node(cx, frag, br, None, true);
        }
        let skip = if rest[i..].starts_with("\r\n") { 2 } else { 1 };
        rest = &rest[i + skip..];
        if rest.is_empty() {
            break;
        }
    }
    frag
}

fn text_node<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, text: String) -> Gc<'s, Node> {
    let doc = node::doc_of(cx, el);
    let t = Node::new_in(cx, doc, NodeKind::Text);
    t.set_data(cx, text);
    t
}

/// Сеттер `innerText`: без CR/LF — один новый текстовый узел (пустая строка — без детей),
/// иначе — «rendered text fragment»; «replace all».
pub(crate) fn set_inner_text<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) {
    let node = if value.contains(['\r', '\n']) {
        Some(text_fragment(cx, el, &value))
    } else if value.is_empty() {
        None
    } else {
        Some(text_node(cx, el, value))
    };
    tree::replace_all(cx, el, node);
}

/// HTML «merge with the next text node».
fn merge_next<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, Node>) -> Fallible<()> {
    let Some(next) = t.next_sibling(cx).filter(|n| n.is_text()) else { return Ok(()) };
    let data = next.data(cx);
    crate::range::char_replace(cx, t, u32::MAX, 0, &data);
    if next.parent(cx).is_some() {
        tree::remove(cx, next)?;
    }
    Ok(())
}

/// Сеттер `outerText` (HTML «outerText setter steps»).
pub(crate) fn set_outer_text<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) -> Fallible<()> {
    let Some(parent) = el.parent(cx) else {
        return Err(dom_err("NoModificationAllowedError", "The element has no parent."));
    };
    let prev = el.prev_sibling(cx);
    let next = el.next_sibling(cx);
    let new = if value.contains(['\r', '\n']) { text_fragment(cx, el, &value) } else { text_node(cx, el, value) };
    tree::replace(cx, parent, new, el)?;
    if let Some(t) = next.and_then(|n| n.prev_sibling(cx)).filter(|n| n.is_text()) {
        merge_next(cx, t)?;
    }
    if let Some(p) = prev.filter(|p| p.is_text()) {
        merge_next(cx, p)?;
    }
    Ok(())
}
