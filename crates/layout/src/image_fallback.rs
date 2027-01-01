// Copyright 2014 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/html/:
//   html_image_fallback_helper.cc (`TreatImageAsReplaced`, `ImageSmallerThanAltImage`,
//   `ImageRepresentsNothing`, `AdjustHostStyle`, `HTMLAltTextContainerElement::AdjustStyle`,
//   `HTMLAltTextImageElement::AdjustStyle`, `CreateAltTextShadowTree`), html_image_element.cc
//   (`CreateLayoutObject`: запасное содержимое — `LayoutBlockFlow`).

//! Запасное содержимое изображения (`img` без картинки, `input type=image` без источника): теневое
//! дерево `#alttext-container` → [`#alttext-image` 16×16 с плавающим значком, `#alttext`]. Дерево
//! видно только раскладке: бокс хозяина — блочный контейнер (строчный `display: inline` ведёт себя
//! как `inline-block`), синтетические боксы не принадлежат ни одному узлу страницы. Значок не
//! рисуется (долг `SPEC.md`), его размеры — да.

use std::rc::Rc;
use std::sync::Arc;

use taffy::Display;
use untra_css::{PropertyId as P, Rgba, Unit, Value, ValueId as K};
use untra_style::ComputedStyle;

use crate::boxes::{BoxTree, Kind, Level, Prev, TextSrc};
use crate::calc::{Lp, lp};
use crate::generated::Part;
use crate::replaced::Replaced;
use crate::{ImageFallback, LayoutTree, NaturalSize, convert};

/// Сторона значка в `px` (`CreateAltTextShadowTree`: `width="16" height="16"`).
const ICON: f64 = 16.0;

/// Хозяин запасного содержимого: стиль после `AdjustHostStyle` и данные `StyleUAShadowHostData`.
pub(crate) struct Host {
    pub style: Arc<ComputedStyle>,
    data: Data,
    /// `input type=image`: строчный хозяин остаётся `LayoutInline` (`image_input_type.cc:113`).
    pub input: bool,
}

/// `StyleUAShadowHostData` после симметрии квирков и до сброса размеров.
struct Data {
    width: Option<Value>,
    height: Option<Value>,
    max_width: Option<Value>,
    max_height: Option<Value>,
    /// `TreatImageAsReplaced`.
    replaced: bool,
    /// `ImageSmallerThanAltImage`.
    smaller: bool,
    /// Значок скрыт (`HTMLAltTextImageElement::AdjustStyle` → `HideBrokenImageIcon`).
    hide_icon: bool,
    text: String,
    quirks: bool,
}

fn is_auto(v: &Option<Value>) -> bool {
    matches!(v, None | Some(Value::Ident(K::Auto)))
}

/// `Length::IsFixed` с `Pixels()`.
fn fixed(v: &Option<Value>) -> Option<f32> {
    match lp(v.as_ref()?)? {
        Lp::Px(n) => Some(n),
        Lp::Calc(_) => None,
    }
}

/// `ImageSmallerThanAltImage`: 16 px значка и 2 px рамки с отступом.
fn smaller_than_alt_image(width: &Option<Value>, height: &Option<Value>) -> bool {
    const PIXELS_FOR_ALT_IMAGE: f32 = 18.0;
    let (w, h) = (fixed(width), fixed(height));
    if w.is_none() && h.is_none() {
        return false;
    }
    if h.is_some_and(|h| h < PIXELS_FOR_ALT_IMAGE) {
        return true;
    }
    w.is_some_and(|w| w < PIXELS_FOR_ALT_IMAGE)
}

/// `ImageRepresentsNothing`.
fn represents_nothing(f: &ImageFallback) -> bool {
    let alt_is_set = f.alt_text.is_some();
    let alt_is_empty = f.alt_text.as_deref().is_some_and(str::is_empty);
    if f.src_set && alt_is_empty {
        return true;
    }
    !f.src_set && (!alt_is_set || alt_is_empty)
}

fn px(v: f64) -> Value {
    Value::Numeric(v, Unit::Length("px"))
}

/// `HTMLImageFallbackHelper::AdjustHostStyle`: симметрия размеров квирков, данные хозяина и сброс
/// `width`/`height`/`aspect-ratio` у строчного хозяина, который не считается замещаемым.
pub(crate) fn host(style: &ComputedStyle, f: &ImageFallback, quirks: bool) -> Host {
    let mut s = style.clone();
    let get = |s: &ComputedStyle, p: P| s.get(p).cloned();
    let mut width = get(&s, P::Width);
    let mut height = get(&s, P::Height);
    if quirks {
        // Как у `img`: одна заданная сторона задаёт вторую.
        if !is_auto(&width) && is_auto(&height) {
            height = width.clone();
            s.set(P::Height, width.clone().unwrap_or(Value::Ident(K::Auto)));
        } else if !is_auto(&height) && is_auto(&width) {
            width = height.clone();
            s.set(P::Width, height.clone().unwrap_or(Value::Ident(K::Auto)));
        }
    }
    let has_ratio = convert::aspect_ratio(&s).1.is_some();
    let has_intrinsic = !is_auto(&width) && !is_auto(&height);
    let from_ratio = has_ratio && (!is_auto(&width) || !is_auto(&height));
    let replaced = (has_intrinsic || from_ratio) && (quirks || f.alt_attr_empty);
    let smaller = smaller_than_alt_image(&width, &height);
    let hide_icon = if replaced {
        smaller
    } else {
        represents_nothing(f)
    };
    let data = Data {
        max_width: get(&s, P::MaxWidth),
        max_height: get(&s, P::MaxHeight),
        width,
        height,
        replaced,
        smaller,
        hide_icon,
        text: f.alt_text.clone().unwrap_or_default(),
        quirks,
    };
    if !replaced && is_plain_inline(&s) {
        s.set(P::Width, Value::Ident(K::Auto));
        s.set(P::Height, Value::Ident(K::Auto));
        s.set(P::AspectRatio, Value::Ident(K::Auto));
    }
    Host {
        style: Arc::new(s),
        data,
        input: f.input,
    }
}

/// `builder.Display() == EDisplay::kInline`: ровно `inline` (не `inline list-item`, `ruby`, `inline flex`).
fn is_plain_inline(s: &ComputedStyle) -> bool {
    match s.get(P::Display) {
        Some(Value::Ident(K::Inline)) => true,
        Some(Value::List(_, v)) => matches!(v.as_slice(), [Value::Ident(K::Inline)] | [Value::Ident(K::Inline), Value::Ident(K::Flow)]),
        _ => false,
    }
}

fn or_auto(v: &Option<Value>) -> Value {
    v.clone().unwrap_or(Value::Ident(K::Auto))
}

fn or_none(v: &Option<Value>) -> Value {
    v.clone().unwrap_or(Value::Ident(K::None))
}

/// Стиль `#alttext-container` (`HTMLAltTextContainerElement::AdjustStyle`).
fn container_style(host: &ComputedStyle, d: &Data) -> ComputedStyle {
    let mut s = ComputedStyle::inherit_from(host);
    // `AlignToBaseline`: в квирках при заданных обеих сторонах.
    if d.quirks && !is_auto(&d.width) && !is_auto(&d.height) {
        s.set(P::VerticalAlign, Value::Ident(K::Baseline));
    }
    if !d.replaced {
        return s;
    }
    // `ShowAsReplaced`.
    s.set(P::PointerEvents, Value::Ident(K::None));
    s.set(P::OverflowX, Value::Ident(K::Hidden));
    s.set(P::OverflowY, Value::Ident(K::Hidden));
    s.set(P::Display, Value::Ident(K::FlowRoot));
    s.set(P::MaxHeight, or_none(&d.max_height));
    s.set(P::Height, or_auto(&d.height));
    s.set(P::Width, or_auto(&d.width));
    s.set(P::MaxWidth, or_none(&d.max_width));
    if !d.smaller {
        // `ShowBorder`: рамка и отступ в один пиксель (при масштабе 1).
        let silver = Value::Color(Rgba {
            r: 192.0,
            g: 192.0,
            b: 192.0,
            a: 1.0,
        });
        for (w, st, c, pad) in [
            (P::BorderTopWidth, P::BorderTopStyle, P::BorderTopColor, P::PaddingTop),
            (P::BorderRightWidth, P::BorderRightStyle, P::BorderRightColor, P::PaddingRight),
            (P::BorderBottomWidth, P::BorderBottomStyle, P::BorderBottomColor, P::PaddingBottom),
            (P::BorderLeftWidth, P::BorderLeftStyle, P::BorderLeftColor, P::PaddingLeft),
        ] {
            s.set(w, px(1.0));
            s.set(st, Value::Ident(K::Solid));
            s.set(c, silver.clone());
            s.set(pad, px(1.0));
        }
        s.set(P::BoxSizing, Value::Ident(K::BorderBox));
    }
    s
}

/// Стиль `#alttext-image`: `width`/`height` 16, `align=left` (плавающий), поля 0
/// (`ShowBrokenImageIcon`: `flow-root`, плавающий у начала строки; `inlinified` —
/// `IsInInlinifyingDisplay`, значок внутри ruby: `inline` без `float`).
fn icon_style(container: &ComputedStyle, inlinified: bool) -> ComputedStyle {
    let mut s = ComputedStyle::inherit_from(container);
    s.set(P::Width, px(ICON));
    s.set(P::Height, px(ICON));
    for m in [P::MarginTop, P::MarginRight, P::MarginBottom, P::MarginLeft] {
        s.set(m, px(0.0));
    }
    if inlinified {
        s.set(P::Display, Value::Ident(K::Inline));
        // Подсказка `align=left` (`ApplyAlignmentAttributeToStyle`).
        s.set(P::VerticalAlign, Value::Ident(K::Top));
        s.set(P::Float, Value::Ident(K::None));
        return s;
    }
    s.set(P::Display, Value::Ident(K::FlowRoot));
    let rtl = convert::direction(container) == taffy::Direction::Rtl;
    s.set(P::Float, Value::Ident(if rtl { K::Right } else { K::Left }));
    s
}

impl<T: LayoutTree> BoxTree<'_, T> {
    /// Синтетический бокс со стилем `style` в детях `parent` (как `build_pseudo`, без текста):
    /// `None` — `display: none`. Дети добавляет вызывающий, потом — `close_box`.
    pub(crate) fn synthetic(
        &mut self,
        host: u32,
        style: &Arc<ComputedStyle>,
        replaced: bool,
        parent: usize,
    ) -> Option<(usize, Level, bool)> {
        let convert::BoxKind::Box(display) = convert::box_kind(style, false) else {
            return None;
        };
        let mut s = convert::element_style(style, display);
        let floats_or_oof = s.position.is_out_of_flow() || s.float != taffy::Float::None;
        let in_inline_flow = !floats_or_oof
            && matches!(
                self.nodes[parent].style.display,
                Display::Block | Display::FlowRoot
            );
        let mut outer = if in_inline_flow {
            convert::outer_display(style)
        } else {
            convert::Outer::Block
        };
        let sized = replaced.then(|| {
            s.item_is_replaced = true;
            s.aspect_ratio = None;
            if outer == convert::Outer::Inline {
                outer = convert::Outer::AtomicInline;
            }
            Box::new(Replaced::new(
                NaturalSize::fixed(ICON as f32, ICON as f32),
                style,
                &self.nodes[parent].style,
            ))
        });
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
                pseudo: Some(Part::OWN),
            },
            s,
            order,
        );
        self.nodes[n].claims = claims;
        self.nodes[n].replaced = sized;
        self.nodes[parent].children.push(n);
        self.scrollbars(n, parent, style, None);
        Some((n, level, floats_or_oof))
    }

    /// Теневое дерево запасного содержимого хозяина `idx` — в детей бокса `target`
    /// (`CreateAltTextShadowTree`).
    pub(crate) fn image_fallback_boxes(
        &mut self,
        idx: u32,
        h: &Host,
        target: usize,
        prev: &mut Option<Prev>,
    ) {
        let cs = Arc::new(container_style(&h.style, &h.data));
        let Some((c, level, floats)) = self.synthetic(idx, &cs, false, target) else {
            return;
        };
        let mut p = None;
        if !h.data.hide_icon {
            // Контейнер строчный (не `ShowAsReplaced`) и передаёт шаг хозяина дальше.
            let inlinified = !h.data.replaced && h.style.inlinifies_children();
            let is = Arc::new(icon_style(&cs, inlinified));
            if let Some((i, lv, fl)) = self.synthetic(idx, &is, true, c) {
                self.close_box(i, lv, fl, &mut p);
            }
        }
        if !h.data.text.is_empty() {
            let text: Rc<str> = Rc::from(h.data.text.as_str());
            let n = self.push(
                Kind::Text {
                    src: TextSrc::Generated { el: idx, part: Part::OWN, text },
                    cs: cs.clone(),
                },
                convert::text_style(&cs),
                0,
            );
            self.nodes[c].children.push(n);
        }
        self.close_box(c, level, floats, prev);
    }
}
