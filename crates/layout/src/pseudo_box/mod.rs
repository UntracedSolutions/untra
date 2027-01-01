// Copyright (C) 2012 Google Inc. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//     * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//     * Neither the name of Google Inc. nor the names of its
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
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/:
//   dom/pseudo_element.cc (`PseudoElement::AttachLayoutTree`: счётчики псевдоэлемента вокруг
//   содержимого, ребёнок на каждый элемент `content`), layout/list/list_marker.cc
//   (`MarkerText`, `GetListStyleCategory`; Copyright 2020 The Chromium Authors, BSD).
//   Поведение по dom/element.cc (порядок вставки `::marker`, `::before`, дети, `::after`) —
//   код свой (ADR 010).

//! Боксы псевдоэлементов `::before`, `::after` и `::marker` (CSS Pseudo 4 §4–5, CSS Lists 3 §3):
//! бокс со стилем псевдоэлемента среди детей хозяина, в нём — текст `content` (строки,
//! счётчики, кавычки). Маркер снаружи (`list-style-position: outside`) строку не занимает —
//! его бокс не строится; пустой пункт списка с таким маркером — долг (`SPEC.md`). Изображения
//! `content` — замещаемые боксы (`image.rs`); `list-style-image`, `::first-letter`,
//! `::first-line` — долг.

mod counter_style;
mod counters;
mod image;
mod quotes;

use std::rc::Rc;
use std::sync::Arc;

use taffy::Display;
use untra_css::{PropertyId as P, Value, ValueId as K};
use untra_style::{ComputedStyle, Pseudo, Styles};

use crate::LayoutTree;
use crate::boxes::{BoxTree, Kind, Level, Prev, TextSrc};
use crate::convert::{self, BoxKind};
use crate::generated::{Owner, Part};
pub(crate) use counters::Origin;

/// Состояние порядка дерева для сгенерированного содержимого: счётчики и глубина кавычек.
#[derive(Default)]
pub(crate) struct Generated {
    counters: counters::Counters,
    quote_depth: i32,
    /// Глубина кавычек при входе в элементы с `contain: style`.
    saved_depth: Vec<i32>,
}

impl Generated {
    /// Вход в объект с боксом (`CountersAttachmentContext::EnterObject`); `list` — пункт
    /// списка (`display: list-item`).
    pub fn enter<T: LayoutTree>(
        &mut self,
        tree: &T,
        styles: &mut Styles,
        o: Origin,
        cs: &ComputedStyle,
        list: bool,
    ) {
        self.counters.enter(tree, styles, o, cs, list);
        if counters::contains_style(cs) {
            self.saved_depth.push(self.quote_depth);
        }
    }

    /// Выход из объекта (`LeaveObject`).
    pub fn leave<T: LayoutTree>(&mut self, tree: &T, o: Origin, cs: &ComputedStyle) {
        if counters::contains_style(cs)
            && let Some(d) = self.saved_depth.pop()
        {
            self.quote_depth = d;
        }
        self.counters.leave(tree, o, cs);
    }

    /// Элемент `display: contents`: бокса нет, для счётчиков его пропускает
    /// `LayoutParentElement`.
    pub fn contents(&mut self, idx: u32) {
        self.counters.contents.insert(idx);
    }
}

/// `display` с `list-item`; второе — внешний `inline` (Blink `LayoutInlineListItem`).
pub(crate) fn list_item(cs: &ComputedStyle) -> Option<bool> {
    match cs.get(P::Display)? {
        Value::Ident(K::ListItem) => Some(false),
        Value::List(_, l) if l.contains(&Value::Ident(K::ListItem)) => {
            Some(l.contains(&Value::Ident(K::Inline)))
        }
        _ => None,
    }
}

/// Элемент `content` (Blink `ContentData`): у каждого — свой ребёнок бокса псевдоэлемента.
enum Item {
    /// Строка, счётчик, кавычка (`TextContentData`, `CounterContentData`, `QuoteContentData`).
    Text(Rc<str>),
    /// Изображение (`ImageContentData`).
    Image(image::Image),
}

/// Имя стиля счётчика: словом или `<custom-ident>`.
fn style_name(v: Option<&Value>) -> Option<&str> {
    match v? {
        Value::Ident(k) => Some(k.name()),
        Value::CustomIdent(s) => Some(s),
        _ => None,
    }
}

impl<T: LayoutTree> BoxTree<'_, T> {
    /// Бокс псевдоэлемента `pseudo` хозяина `host` со стилем `host_style` — в детей бокса
    /// `parent`; `prev` — предыдущий бокс в потоке `parent`. Хозяин — с боксом или
    /// `display: contents`, не замещаемый и не поле формы (`CanHaveGeneratedChildren`).
    pub(crate) fn pseudo_box(
        &mut self,
        styles: &mut Styles,
        host: u32,
        host_style: &ComputedStyle,
        pseudo: Pseudo,
        parent: usize,
        prev: &mut Option<Prev>,
    ) {
        let marker = pseudo == Pseudo::Marker;
        if marker && list_item(host_style).is_none() {
            return;
        }
        let t = untra_gfx::stages::span(untra_gfx::stages::Stage::Style);
        let style = styles.pseudo_box(self.tree, host, pseudo);
        drop(t);
        let Some(style) = style else {
            return;
        };
        let o = Origin::Pseudo(host, pseudo);
        self.pseudo_ctx.enter(self.tree, styles, o, &style, false);
        let items = self.content(host, o, &style, host_style);
        // Маркер снаружи (`LayoutOutsideListMarker`) строку не занимает.
        let inside = list_item(host_style) == Some(true)
            || matches!(
                host_style.get(P::ListStylePosition),
                Some(Value::Ident(K::Inside))
            );
        if !marker || inside {
            let symbol = marker
                && matches!(style.get(P::Content), Some(Value::Ident(K::Normal)))
                && style_name(host_style.get(P::ListStyleType))
                    .is_some_and(counter_style::symbol);
            self.build_pseudo(host, Part::of(pseudo, false).owner, &style, items, symbol, parent, prev);
        }
        self.pseudo_ctx.leave(self.tree, o, &style);
    }

    /// Элементы `content` хозяина `host` (Blink — ребёнок на элемент `ContentData`); `::marker`
    /// с `content: normal` — текст маркера (`ListMarker::MarkerText`).
    fn content(
        &mut self,
        host: u32,
        o: Origin,
        style: &ComputedStyle,
        host_style: &ComputedStyle,
    ) -> Vec<Item> {
        let items = match style.get(P::Content) {
            Some(Value::List(_, parts)) => match parts.first() {
                Some(Value::List(_, items)) => items.clone(),
                _ => Vec::new(),
            },
            Some(Value::Ident(K::Normal)) => {
                return self
                    .marker_text(o, host_style)
                    .into_iter()
                    .map(Item::Text)
                    .collect();
            }
            _ => Vec::new(),
        };
        let mut out = Vec::new();
        for item in &items {
            let text = match item {
                Value::String(s) => s.clone(),
                Value::Ident(
                    k @ (K::OpenQuote | K::CloseQuote | K::NoOpenQuote | K::NoCloseQuote),
                ) => {
                    let (text, next) = quotes::quote(style, *k, self.pseudo_ctx.quote_depth);
                    self.pseudo_ctx.quote_depth = next;
                    text
                }
                Value::Function(f @ (K::Counter | K::Counters), args) => {
                    let Some(Value::CustomIdent(name)) = args.first() else {
                        continue;
                    };
                    let (sep, st) = match (f, args.get(1)) {
                        (K::Counters, Some(Value::String(sep))) => {
                            (Some(sep.as_str()), args.get(2))
                        }
                        _ => (None, args.get(1)),
                    };
                    let st = style_name(st).unwrap_or("decimal");
                    let values = self
                        .pseudo_ctx
                        .counters
                        .values(self.tree, o, name, sep.is_none());
                    // CSS Lists 3 §4.3: `counters()` — от внешнего к внутреннему через
                    // разделитель.
                    let parts: Vec<String> = values
                        .iter()
                        .rev()
                        .map(|&v| counter_style::represent(st, v))
                        .collect();
                    parts.join(sep.unwrap_or(""))
                }
                // `<image>`: `url()`, `image-set()`, градиенты.
                Value::Function(..) => {
                    out.push(Item::Image(image::Image::of(self.tree, host, item)));
                    continue;
                }
                _ => continue,
            };
            out.push(Item::Text(Rc::from(text)));
        }
        out
    }

    /// Текст маркера при `content: normal`: строка `list-style-type` или представление
    /// порядкового номера (значение счётчика `list-item`) с суффиксом; `list-style-image` — долг.
    fn marker_text(&mut self, o: Origin, host_style: &ComputedStyle) -> Option<Rc<str>> {
        let text = match host_style.get(P::ListStyleType) {
            Some(Value::String(s)) => s.clone(),
            v => {
                let name = style_name(v)?;
                let value = self
                    .pseudo_ctx
                    .counters
                    .values(self.tree, o, "list-item", true)[0];
                counter_style::marker(name, value)
            }
        };
        Some(Rc::from(text))
    }

    /// Бокс `::backdrop` элемента `host` — ребёнок окна. `content` на нём не действует
    /// (`PseudoElement::AttachLayoutTree`).
    pub(crate) fn build_backdrop(&mut self, host: u32, style: &Arc<ComputedStyle>) {
        self.build_pseudo(host, Owner::Backdrop, style, Vec::new(), false, crate::boxes::VIEW, &mut None);
    }

    /// Бокс псевдоэлемента со стилем `style` и содержимым `items` — как бокс элемента в
    /// `BoxTree::element`. `display: contents` — содержимое прямо в `parent` со стилем
    /// псевдоэлемента (CSS Display 3 §2.5).
    #[allow(clippy::too_many_arguments)]
    fn build_pseudo(
        &mut self,
        host: u32,
        owner: Owner,
        style: &Arc<ComputedStyle>,
        items: Vec<Item>,
        symbol: bool,
        parent: usize,
        prev: &mut Option<Prev>,
    ) {
        // Из псевдоэлементов ребёнком окна бывает только `::backdrop`.
        let top = parent == crate::boxes::VIEW;
        let kind = convert::box_kind(style, false);
        let display = match if top { crate::top_layer::box_kind(kind) } else { kind } {
            BoxKind::None => return,
            BoxKind::Contents => {
                let mut p = *prev;
                self.generated_items(host, owner, style, items, symbol, parent, &mut p);
                *prev = p;
                return;
            }
            BoxKind::Box(d) => d,
        };
        let mut s = convert::element_style(style, display);
        if top {
            crate::top_layer::position(&mut s);
        }
        let floats_or_oof = s.position.is_out_of_flow() || s.float != taffy::Float::None;
        let parent_display = self.nodes[parent].style.display;
        let in_inline_flow =
            !floats_or_oof && matches!(parent_display, Display::Block | Display::FlowRoot);
        let outer = if in_inline_flow {
            convert::outer_display(style)
        } else {
            convert::Outer::Block
        };
        // Blink `FlexLayoutAlgorithm::ShouldApplyAutoMinSize`, как у элемента.
        let flex = &self.nodes[parent].style;
        if flex.display == Display::Flex && !floats_or_oof && convert::size_containment(style).1 {
            let min = if convert::is_row(flex.flex_direction) {
                &mut s.min_size.width
            } else {
                &mut s.min_size.height
            };
            if min.is_auto() {
                *min = taffy::LengthPercentageAuto::length(0.0);
            }
        }
        if outer != convert::Outer::Inline {
            convert::apply_containment(&mut s, style);
        }
        if outer == convert::Outer::AtomicInline {
            convert::shrink_to_fit(&mut s);
        }
        if outer == convert::Outer::Inline {
            s.overflow = taffy::Point {
                x: taffy::Overflow::Visible,
                y: taffy::Overflow::Visible,
            };
        }
        let level = match outer {
            convert::Outer::Block => Level::Block,
            convert::Outer::AtomicInline => Level::Atomic,
            convert::Outer::Inline => Level::Inline,
        };
        let inline_box = level == Level::Inline;
        let claims = crate::positioned::claims(style, s.position, inline_box, false);
        let order = convert::order(style);
        let n = self.push(
            Kind::Element {
                idx: host,
                level,
                inline_box,
                cs: style.clone(),
                pseudo: Some(Part { owner, item: false }),
            },
            s,
            order,
        );
        self.nodes[n].claims = claims;
        self.nodes[parent].children.push(n);
        let role = convert::table_role(style).filter(|&r| {
            r == crate::table::Role::Table
                || !(floats_or_oof || matches!(parent_display, Display::Flex | Display::Grid))
        });
        if let Some(r) = role {
            self.nodes[n].table = Some(Box::new(convert::table_part(style, r)));
        }
        self.scrollbars(n, parent, style, None);
        let mut p = None;
        self.generated_items(host, owner, style, items, symbol, n, &mut p);
        self.close_box(n, level, floats_or_oof, prev);
    }

    /// Боксы сгенерированного содержимого `host` со стилем `cs` — в детей `parent`: текст и
    /// изображения. Пустой текст бокса не даёт; пробельный — даёт (не
    /// `Text::TextLayoutObjectIsNeeded`).
    #[allow(clippy::too_many_arguments)]
    fn generated_items(
        &mut self,
        host: u32,
        owner: Owner,
        cs: &Arc<ComputedStyle>,
        items: Vec<Item>,
        symbol: bool,
        parent: usize,
        prev: &mut Option<Prev>,
    ) {
        let part = Part { owner, item: true };
        for item in items {
            let text = match item {
                Item::Text(text) => text,
                Item::Image(image) => {
                    self.content_image(host, owner, cs, &image, parent, prev);
                    continue;
                }
            };
            if text.is_empty() {
                continue;
            }
            let ends_ws = text.ends_with([' ', '\t', '\n', '\x0C', '\r']);
            let n = self.push(
                Kind::Text {
                    src: if symbol {
                        TextSrc::Symbol { el: host, part, text }
                    } else {
                        TextSrc::Generated { el: host, part, text }
                    },
                    cs: cs.clone(),
                },
                convert::text_style(cs),
                0,
            );
            self.nodes[parent].children.push(n);
            *prev = Some(Prev::Text { ends_ws });
        }
    }
}
