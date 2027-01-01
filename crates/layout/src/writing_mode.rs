// Copyright 2020 The Chromium Authors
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
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/:
//   layout/geometry/writing_mode_converter.cc (`SlowToPhysical`, ветки LTR),
//   layout/space_utils.cc (`SetOrthogonalFallbackInlineSize`),
//   layout/constraint_space_builder.h (`AdjustInlineSizeIfNeeded`, `SetAvailableSize`),
//   css/resolver/style_adjuster.cc (`AdjustStyleForDisplay`: строчный бокс другого режима).

//! Вертикальные режимы письма (CSS Writing Modes 4) транспонированием (ADR 086): Taffy и
//! `inline.rs` считают в логических осях бокса — `x` по строке от её левого края (line-left),
//! `y` по блокам от их начала. Стиль бокса хранится в системе того, кто его раскладывает
//! (родителя); у корня режима (режим отличается от родителя) есть второй стиль — в своей системе,
//! им бокс раскладывает своё содержимое. После раскладки (`to_physical`) места, размеры, поля и
//! фрагменты строк переводятся в физические по режиму и физическому размеру контейнера, стили —
//! обратно в физические. Документ без вертикальных режимов не меняется.

use taffy::{
    AvailableSpace, BoxSizing, CollapsibleMarginSet, Dimension, Display, LayoutInput,
    LayoutOutput, Line, NodeId, OofPositioningArea, Point, Rect, RequestedAxis, ResolveOrZero, RunMode, Size, Style,
};
use untra_css::{PropertyId as P, Value, ValueId as K};
use untra_style::ComputedStyle;

use crate::boxes::{BoxTree, Kind, Level, Node, VIEW};
use crate::{from_start, move_edges, to_start, Area, LayoutTree, LayoutUnit, PhysicalOffset, PhysicalRect, PhysicalSize, Viewport};

/// Система координат раскладки по `writing-mode` (Blink `WritingMode`, writing_mode.h:45):
/// `sideways-rl` раскладывается как `vertical-rl` (отличаются ориентация знаков и базовая линия).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Frame {
    #[default]
    Horizontal,
    /// `vertical-rl`, `sideways-rl`: строки сверху вниз, блоки справа налево.
    Rl,
    /// `vertical-lr`: строки сверху вниз, блоки слева направо.
    Lr,
    /// `sideways-lr`: строки снизу вверх, блоки слева направо.
    SidewaysLr,
}

impl Frame {
    pub(crate) fn of(cs: &ComputedStyle) -> Frame {
        Frame::of_mode(Frame::mode(Some(cs)))
    }

    fn of_mode(mode: K) -> Frame {
        match mode {
            K::VerticalRl | K::SidewaysRl => Frame::Rl,
            K::VerticalLr => Frame::Lr,
            K::SidewaysLr => Frame::SidewaysLr,
            _ => Frame::Horizontal,
        }
    }

    /// Вычисленное значение `writing-mode` (`HorizontalTb` — и при его отсутствии).
    fn mode(cs: Option<&ComputedStyle>) -> K {
        match cs.and_then(|c| c.get(P::WritingMode)) {
            Some(Value::Ident(k @ (K::VerticalRl | K::VerticalLr | K::SidewaysRl | K::SidewaysLr))) => *k,
            _ => K::HorizontalTb,
        }
    }

    pub(crate) fn vertical(self) -> bool {
        self != Frame::Horizontal
    }

    /// Физические стороны → логические (`left`/`right` — начало и конец строки слева направо,
    /// `top`/`bottom` — начало и конец блоков).
    pub(crate) fn sides<T: Copy>(self, r: Rect<T>) -> Rect<T> {
        match self {
            Frame::Horizontal => r,
            Frame::Rl => Rect {
                left: r.top,
                right: r.bottom,
                top: r.right,
                bottom: r.left,
            },
            Frame::Lr => Rect {
                left: r.top,
                right: r.bottom,
                top: r.left,
                bottom: r.right,
            },
            Frame::SidewaysLr => Rect {
                left: r.bottom,
                right: r.top,
                top: r.left,
                bottom: r.right,
            },
        }
    }

    /// Логические стороны → физические (обратное к `sides`).
    pub(crate) fn physical_sides<T: Copy>(self, r: Rect<T>) -> Rect<T> {
        match self {
            Frame::Horizontal => r,
            Frame::Rl => Rect {
                top: r.left,
                bottom: r.right,
                right: r.top,
                left: r.bottom,
            },
            Frame::Lr => Rect {
                top: r.left,
                bottom: r.right,
                left: r.top,
                right: r.bottom,
            },
            Frame::SidewaysLr => Rect {
                bottom: r.left,
                top: r.right,
                left: r.top,
                right: r.bottom,
            },
        }
    }

    /// Прямоугольник краёв (в осях бокса, от его рамки) → физический; `ls` — размер бокса в
    /// логических осях. Блочная ось `vertical-rl` смотрит влево, `sideways-lr` — вверх: края
    /// зеркалятся по размеру бокса, как в `place`.
    fn edges_to_physical(self, r: Rect<f32>, ls: Size<f32>) -> Rect<f32> {
        match self {
            Frame::Horizontal => r,
            Frame::Rl => Rect {
                left: ls.height - r.bottom,
                right: ls.height - r.top,
                top: r.left,
                bottom: r.right,
            },
            Frame::Lr => Rect {
                left: r.top,
                right: r.bottom,
                top: r.left,
                bottom: r.right,
            },
            Frame::SidewaysLr => Rect {
                left: r.top,
                right: r.bottom,
                top: ls.width - r.right,
                bottom: ls.width - r.left,
            },
        }
    }

    /// Обратное к `edges_to_physical`.
    fn edges_to_logical(self, r: Rect<f32>, ls: Size<f32>) -> Rect<f32> {
        match self {
            Frame::Horizontal => r,
            Frame::Rl => Rect {
                left: r.top,
                right: r.bottom,
                top: ls.height - r.right,
                bottom: ls.height - r.left,
            },
            Frame::Lr => Rect {
                left: r.top,
                right: r.bottom,
                top: r.left,
                bottom: r.right,
            },
            Frame::SidewaysLr => Rect {
                left: ls.width - r.bottom,
                right: ls.width - r.top,
                top: r.left,
                bottom: r.right,
            },
        }
    }

    /// Физическая ось (0 — горизонталь, 1 — вертикаль) логических осей строки и блоков и признак
    /// «против физического направления» (`WritingModeConverter`: блоки `vertical-rl` идут влево,
    /// строки `sideways-lr` — вверх).
    fn axes(self) -> [(usize, bool); 2] {
        match self {
            Frame::Horizontal => [(0, false), (1, false)],
            Frame::Rl => [(1, false), (0, true)],
            Frame::Lr => [(1, false), (0, false)],
            Frame::SidewaysLr => [(1, true), (0, false)],
        }
    }

    pub(crate) fn size<T>(self, s: Size<T>) -> Size<T> {
        if self.vertical() {
            Size {
                width: s.height,
                height: s.width,
            }
        } else {
            s
        }
    }

    /// Место логического прямоугольника `(x, y, w, h)` в контейнере физического размера `outer`
    /// (`WritingModeConverter::SlowToPhysical`, LTR: `x` Taffy отсчитывается от line-left).
    pub(crate) fn place(self, x: f32, y: f32, w: f32, h: f32, outer: Size<f32>) -> Point<f32> {
        match self {
            Frame::Horizontal => Point { x, y },
            Frame::Rl => Point {
                x: outer.width - y - h,
                y: x,
            },
            Frame::Lr => Point { x: y, y: x },
            Frame::SidewaysLr => Point {
                x: y,
                y: outer.height - x - w,
            },
        }
    }

    fn rect(self, r: PhysicalRect, outer: PhysicalSize) -> PhysicalRect {
        let (x, y) = (r.offset.left, r.offset.top);
        let (w, h) = (r.size.width, r.size.height);
        let size = PhysicalSize {
            width: h,
            height: w,
        };
        let offset = match self {
            Frame::Horizontal => return r,
            Frame::Rl => PhysicalOffset {
                left: outer.width - y - h,
                top: x,
            },
            Frame::Lr => PhysicalOffset { left: y, top: x },
            Frame::SidewaysLr => PhysicalOffset {
                left: y,
                top: outer.height - x - w,
            },
        };
        PhysicalRect { offset, size }
    }
}

/// Стиль Taffy в системе `frame` из физического.
pub(crate) fn to_logical(s: &Style, frame: Frame) -> Style {
    if !frame.vertical() {
        return s.clone();
    }
    Style {
        overflow: Point {
            x: s.overflow.y,
            y: s.overflow.x,
        },
        scrollbar_width: s.scrollbar_height,
        scrollbar_height: s.scrollbar_width,
        inset: frame.sides(s.inset),
        size: frame.size(s.size),
        min_size: frame.size(s.min_size),
        max_size: frame.size(s.max_size),
        aspect_ratio: s.aspect_ratio.map(|r| 1.0 / r),
        margin: frame.sides(s.margin),
        padding: frame.sides(s.padding),
        border: frame.sides(s.border),
        ..s.clone()
    }
}

/// Стиль Taffy в системе `frame` — в физический (обратное к `to_logical`).
pub(crate) fn to_physical_style(s: &Style, frame: Frame) -> Style {
    if !frame.vertical() {
        return s.clone();
    }
    Style {
        overflow: Point {
            x: s.overflow.y,
            y: s.overflow.x,
        },
        scrollbar_width: s.scrollbar_height,
        scrollbar_height: s.scrollbar_width,
        inset: frame.physical_sides(s.inset),
        size: frame.size(s.size),
        min_size: frame.size(s.min_size),
        max_size: frame.size(s.max_size),
        aspect_ratio: s.aspect_ratio.map(|r| 1.0 / r),
        margin: frame.physical_sides(s.margin),
        padding: frame.physical_sides(s.padding),
        border: frame.physical_sides(s.border),
        ..s.clone()
    }
}

/// Корень режима письма: бокс, чей режим отличается от режима родителя.
pub(crate) struct Boundary {
    /// Система родителя: в ней `Node::style`.
    pub outer: Frame,
    /// Стиль в своей системе (`Node::frame`): им бокс раскладывает содержимое.
    pub inner: Style,
    /// Запасной размер по строке ортогонального корня (`SetOrthogonalFallbackInlineSize`).
    pub fallback: f32,
}

fn cs(kind: &Kind) -> Option<&ComputedStyle> {
    match kind {
        Kind::View => None,
        Kind::Element { cs, .. }
        | Kind::Anonymous { cs }
        | Kind::Break { cs, .. }
        | Kind::Text { cs, .. } => Some(cs.as_ref()),
    }
}

/// Строчный бокс другого режима, чем у родителя, — атомарный (Blink
/// `StyleAdjuster::AdjustStyleForDisplay`: `inline` → `inline-block`).
pub(crate) fn makes_atomic(style: &ComputedStyle, parent: &Kind) -> bool {
    is_root(style, Frame::mode(cs(parent)))
}

/// Корень режима письма (Blink `IsWritingModeRoot`, layout_box.h:797): сравнивается само
/// значение `writing-mode`, а не система осей — `sideways-rl` в `vertical-rl` корень.
fn is_root(style: &ComputedStyle, parent: K) -> bool {
    Frame::mode(Some(style)) != parent
}

/// Режим письма окна (Blink `StyleResolver::PropagateStyleToViewport`): у первого `body`, если у
/// него есть бокс, иначе у корня. Остановка распространения (`contain`) не поддержана — как в
/// `ViewportPropagation`. Стиль раскладки `html` получает режим окна (`LayoutStyleForElement`), поэтому
/// `html` и `body` в окне с режимом `body` — параллельный поток, не ортогональный корень.
fn view_mode<T: LayoutTree>(b: &BoxTree<'_, T>) -> K {
    let Some(&root) = b.nodes[VIEW].children.first() else {
        return K::HorizontalTb;
    };
    let body = crate::first_body(b.tree);
    let boxed = b.nodes[root].children.iter().find(|&&c| {
        matches!(
            &b.nodes[c].kind,
            Kind::Element { idx, pseudo: None, .. } if Some(*idx) == body
        )
    });
    Frame::mode(cs(&b.nodes[*boxed.unwrap_or(&root)].kind))
}

/// Окно в логической системе: стиль и рамка по режиму `view_mode`.
fn prepare_view<T: LayoutTree>(b: &mut BoxTree<'_, T>, mode: K) {
    let frame = Frame::of_mode(mode);
    b.nodes[VIEW].frame = frame;
    if frame.vertical() {
        let phys = std::mem::take(&mut b.nodes[VIEW].style);
        b.nodes[VIEW].style = to_logical(&phys, frame);
    }
}

/// Системы координат и стили всех боксов после сборки дерева. Без вертикальных режимов — ничего.
pub(crate) fn prepare<T: LayoutTree>(b: &mut BoxTree<'_, T>, viewport: Viewport) {
    let view = view_mode(b);
    if !Frame::of_mode(view).vertical()
        && b
            .nodes
            .iter()
            .all(|n| cs(&n.kind).is_none_or(|s| !Frame::of(s).vertical()))
    {
        return;
    }
    prepare_view(b, view);
    let cb = (b.nodes[VIEW].frame, view);
    visit(b, VIEW, viewport, view, view, [cb, cb]);
}

/// Содержащий блок вынесенных: рамка и режим письма (`absolute`, `fixed`).
type Cb = (Frame, K);

/// `pmode` — режим раскладки `n`: у корневого элемента он равен режиму окна (Blink
/// `HTMLHtmlElement::LayoutStyleForElement`: стиль раскладки `html` получает `writing-mode` и
/// `direction` окна от `body`), у безымянных боксов и текста — режим родителя.
fn visit<T: LayoutTree>(
    b: &mut BoxTree<'_, T>,
    n: usize,
    viewport: Viewport,
    view: K,
    pmode: K,
    cbs: [Cb; 2],
) {
    let pf = b.nodes[n].frame;
    let block_flow = matches!(b.nodes[n].style.display, Display::Block | Display::FlowRoot);
    let kids = b.nodes[n].children.clone();
    // После корня документа в окне — боксы верхнего слоя, у них режим свой.
    let html = kids.first().copied().filter(|_| n == VIEW);
    for c in kids {
        let cmode = match &b.nodes[c].kind {
            Kind::Element { .. } if html == Some(c) => view,
            Kind::Element { cs, .. } => Frame::mode(Some(cs.as_ref())),
            _ => pmode,
        };
        let own = Frame::of_mode(cmode);
        b.nodes[c].frame = own;
        // Система стиля бокса — его содержащего блока: у вынесенного это не родитель в дереве
        // (Blink `OutOfFlowLayoutPart`: вставки физические, размеры — в системе самого бокса,
        // `ContainingBlockInfo::writing_direction`).
        let (sf, smode) = match b.nodes[c].style.position {
            taffy::Position::Absolute => cbs[0],
            taffy::Position::Fixed => cbs[1],
            _ => (pf, pmode),
        };
        let root = cmode != smode;
        if sf.vertical() || root {
            let phys = std::mem::take(&mut b.nodes[c].style);
            let mut outer = to_logical(&phys, sf);
            if root && b.nodes[c].replaced.is_none() {
                let mut inner = to_logical(&phys, own);
                // Корень режима — новый контекст форматирования (Blink
                // `CreatesNewFormattingContext`: `IsWritingModeRoot`).
                if outer.display == Display::Block {
                    outer.display = Display::FlowRoot;
                    inner.display = Display::FlowRoot;
                }
                if own.vertical() != sf.vertical() {
                    // Размер по блокам — по содержимому: ключевые слова размера по блочной оси
                    // ведут себя как `auto`.
                    if inner.size.height.is_sizing_keyword() {
                        inner.size.height = Dimension::auto();
                    }
                    // Блочный бокс в блочном потоке не растягивается по строке родителя: она —
                    // его блочная ось, `auto` там — по содержимому.
                    if block_flow && outer.size.width.is_auto() && !outer.position.is_out_of_flow()
                    {
                        outer.size.width = Dimension::fit_content();
                    }
                }
                let parent_style = match &b.nodes[n].boundary {
                    Some(bd) => &bd.inner,
                    None => &b.nodes[n].style,
                };
                let fallback = fallback(parent_style, pf, viewport);
                b.nodes[c].boundary = Some(Box::new(Boundary {
                    outer: sf,
                    inner,
                    fallback,
                }));
            }
            b.nodes[c].style = outer;
        }
        let claims = b.nodes[c].claims;
        let here = (own, cmode);
        let next = [
            if claims.absolute { here } else { cbs[0] },
            if claims.fixed { here } else { cbs[1] },
        ];
        visit(b, c, viewport, view, cmode, next);
    }
}

/// `SetOrthogonalFallbackInlineSize`: высота начального содержащего блока по блочной оси
/// родителя, не больше заданной в пикселях логической высоты родителя (поле содержимого).
/// `parent` — стиль родителя в его системе.
fn fallback(parent: &Style, frame: Frame, viewport: Viewport) -> f32 {
    let icb = if frame.vertical() {
        viewport.width
    } else {
        viewport.height
    };
    let fixed = |v: taffy::LengthPercentageAuto| match v.expand() {
        taffy::ExpandedLengthPercentageAuto::Length(v) => Some(v),
        _ => None,
    };
    let lp = |v: taffy::LengthPercentage| match v.expand() {
        taffy::ExpandedLengthPercentage::Length(v) => Some(v),
        _ => None,
    };
    let mut size = LayoutUnit::MAX;
    if let taffy::ExpandedDimension::Length(h) = parent.size.height.expand() {
        size = LayoutUnit::from_f32(h);
    }
    if let Some(m) = fixed(parent.max_size.height) {
        size = size.min(LayoutUnit::from_f32(m));
    }
    if let Some(m) = fixed(parent.min_size.height) {
        size = size.max(LayoutUnit::from_f32(m));
    }
    if parent.box_sizing == BoxSizing::BorderBox {
        let (Some(pt), Some(pb)) = (lp(parent.padding.top), lp(parent.padding.bottom)) else {
            return icb.to_f32();
        };
        let border = lp(parent.border.top).unwrap_or(0.0) + lp(parent.border.bottom).unwrap_or(0.0);
        size -= LayoutUnit::from_f32(border + pt + pb);
        size = size.clamp_negative_to_zero();
    }
    icb.min(size).to_f32()
}

/// Вынесенные кандидаты и область расстановки `out` (в системе `from`, от рамки бокса размера
/// `out.size`) — в систему `to`: оси переставляются и зеркалятся по физическому направлению,
/// края выравнивания меняются местами вместе с зеркалом.
fn oof_to_frame(out: &mut LayoutOutput, from: Frame, to: Frame) {
    if from == to {
        return;
    }
    let (fa, ta) = (from.axes(), to.axes());
    let mut len = [0.0f32; 2];
    len[fa[0].0] = out.size.width;
    len[fa[1].0] = out.size.height;
    // Для оси `a` системы `to`: ось `b` системы `from` на той же физической оси и зеркало.
    let map = |a: usize| {
        let b = usize::from(fa[1].0 == ta[a].0);
        (b, fa[b].1 != ta[a].1, len[ta[a].0])
    };
    let line = |l: taffy::Line<f32>, flip: bool, l_len: f32| {
        if flip {
            taffy::Line {
                start: l_len - l.end,
                end: l_len - l.start,
            }
        } else {
            l
        }
    };
    let edge = |e: taffy::AxisStaticEdge, flip: bool| match (e, flip) {
        (taffy::AxisStaticEdge::Start, true) => taffy::AxisStaticEdge::End,
        (taffy::AxisStaticEdge::End, true) => taffy::AxisStaticEdge::Start,
        (e, _) => e,
    };
    for c in out.oof_candidates.as_mut_slice() {
        let old = [c.static_position.x, c.static_position.y];
        let mut new = old;
        for (a, slot) in new.iter_mut().enumerate() {
            let (b, flip, l) = map(a);
            *slot = taffy::AxisStaticPosition {
                area: line(old[b].area, flip, l),
                align: taffy::AxisStaticAlign {
                    keyword: edge(old[b].align.keyword, flip),
                    fallback: edge(old[b].align.fallback, flip),
                    ..old[b].align
                },
            };
        }
        c.static_position = Point {
            x: new[0],
            y: new[1],
        };
    }
    if let Some(area) = out.oof_positioning_area.as_mut() {
        let old = [
            (area.offset.x, area.size.width),
            (area.offset.y, area.size.height),
        ];
        let mut new = old;
        for (a, slot) in new.iter_mut().enumerate() {
            let (b, flip, l) = map(a);
            let r = line(
                taffy::Line {
                    start: old[b].0,
                    end: old[b].0 + old[b].1,
                },
                flip,
                l,
            );
            *slot = (r.start, r.end - r.start);
        }
        *area = OofPositioningArea {
            size: Size {
                width: new[0].1,
                height: new[1].1,
            },
            offset: Point {
                x: new[0].0,
                y: new[1].0,
            },
        };
    }
}

fn swap<T>(s: Size<T>) -> Size<T> {
    Size {
        width: s.height,
        height: s.width,
    }
}

/// Раскладка корня режима (`BoxTree::compute_node`): содержимое — в своей системе со своим
/// стилем, входы и выход ортогонального корня транспонируются.
pub(crate) fn compute<T: LayoutTree>(
    b: &mut BoxTree<'_, T>,
    id: NodeId,
    inputs: LayoutInput,
) -> LayoutOutput {
    let n = usize::from(id);
    let mut bd = b.nodes[n].boundary.take().expect("корень режима");
    let orthogonal = bd.outer.vertical() != b.nodes[n].frame.vertical();
    std::mem::swap(&mut b.nodes[n].style, &mut bd.inner);
    let own = if orthogonal {
        transpose_input(inputs, bd.fallback)
    } else {
        inputs
    };
    let mut own = LayoutInput {
        vertical_margins_are_collapsible: Line::FALSE,
        ..own
    };
    if orthogonal {
        own.known_dimensions.width = own.known_dimensions.width.or_else(|| fit_content(b, id, own));
    }
    let mut out = b.compute_node(id, own, None);
    std::mem::swap(&mut b.nodes[n].style, &mut bd.inner);
    let outer_frame = bd.outer;
    let own_border = bd.inner.border;
    b.nodes[n].boundary = Some(bd);
    // Статические позиции и область вынесенных уходят вверх в системе родителя
    // (`OutOfFlowLayoutPart`: положение физическое, затем в системе содержащего блока).
    oof_to_frame(&mut out, b.nodes[n].frame, outer_frame);
    let node = &b.nodes[n];
    if node.frame != outer_frame {
        // Края переполнения: из системы корня — в физические, оттуда — в систему родителя.
        let own_border = own_border.resolve_or_zero(None, crate::calc::resolve);
        let border = node.style.border.resolve_or_zero(None, crate::calc::resolve);
        let rtl = node.style.direction == taffy::Direction::Rtl;
        let own_size = out.size;
        if orthogonal {
            out.size = swap(out.size);
        }
        let own = from_start(out.scrollable_overflow_rect, rtl, own_border, own_size);
        let physical = node.frame.edges_to_physical(own, own_size);
        let outer = outer_frame.edges_to_logical(physical, out.size);
        out.scrollable_overflow_rect = to_start(outer, rtl, border, out.size);
    }
    if orthogonal {
        // Базовой линии в оси родителя у ортогонального бокса нет (`FirstBaseline` в чужом
        // режиме): строка синтезирует её от края.
        out.baselines = taffy::Baselines::NONE;
    }
    // Новый контекст форматирования: поля с потомками не схлопываются, свои добавит родитель.
    out.top_margin = CollapsibleMarginSet::ZERO;
    out.bottom_margin = CollapsibleMarginSet::ZERO;
    out.margins_can_collapse_through = false;
    if inputs.run_mode == RunMode::PerformLayout {
        b.nodes[n].end_margin = CollapsibleMarginSet::ZERO;
    }
    out
}

/// Размер по строке ортогонального корня с `auto`: в блочном контейнере непараллельному ребёнку
/// `SetInlineAutoBehavior` не ставится, остаётся `kFitContent` (block_layout_algorithm.cc:3496) —
/// `min(max-content, max(min-content, доступное − поля))` (`ComputeInlineSizeForFragment`).
/// Стиль `b.nodes[id]` — уже свой.
fn fit_content<T: LayoutTree>(b: &mut BoxTree<'_, T>, id: NodeId, i: LayoutInput) -> Option<f32> {
    let s = &b.nodes[usize::from(id)].style;
    let AvailableSpace::Definite(avail) = i.available_space.width else {
        return None;
    };
    if !s.size.width.is_auto() || i.run_mode == RunMode::PerformHiddenLayout {
        return None;
    }
    let margin = s
        .margin
        .resolve_or_zero(i.parent_size.width, crate::calc::resolve)
        .horizontal_axis_sum();
    let mut measure = |a: AvailableSpace| {
        let probe = LayoutInput {
            run_mode: RunMode::ComputeSize,
            axis: RequestedAxis::Horizontal,
            known_dimensions: Size::NONE,
            available_space: Size {
                width: a,
                height: i.available_space.height,
            },
            ..i
        };
        b.compute_node(id, probe, None).size.width
    };
    let min = measure(AvailableSpace::MinContent);
    let max = measure(AvailableSpace::MaxContent);
    Some(max.min(min.max(avail - margin)))
}

/// Входы ортогонального корня в его системе: доступный размер по строке — определённая высота
/// родителя, иначе запасной (`AdjustInlineSizeIfNeeded`); основа процентов — так же.
fn transpose_input(i: LayoutInput, fallback: f32) -> LayoutInput {
    let inline = i.parent_size.height;
    LayoutInput {
        axis: match i.axis {
            RequestedAxis::Horizontal => RequestedAxis::Vertical,
            RequestedAxis::Vertical => RequestedAxis::Horizontal,
            RequestedAxis::Both => RequestedAxis::Both,
        },
        known_dimensions: swap(i.known_dimensions),
        known_dimensions_are_definite: swap(i.known_dimensions_are_definite),
        parent_size: Size {
            width: inline.or(Some(fallback)),
            height: i.parent_size.width,
        },
        available_space: Size {
            // И при замере содержимого родителя: блочный размер ребёнка от него не зависит.
            width: AvailableSpace::Definite(inline.unwrap_or(fallback)),
            height: i.available_space.width,
        },
        ..i
    }
}

/// Опорная система для детей бокса: режим и физический размер того, от чьей рамки отсчитаны
/// их места (у строчного бокса — корень строчного контекста).
#[derive(Clone, Copy)]
struct Ref {
    frame: Frame,
    size: Size<f32>,
    /// Сдвиг содержимого от полос прокрутки ([`bar_shift`]).
    shift: Point<f32>,
}

/// Перевод раскладки в физические координаты: места, размеры, поля, фрагменты строк — по режиму
/// контейнера, стили — обратно в физические.
pub(crate) fn to_physical<T: LayoutTree>(b: &mut BoxTree<'_, T>) {
    if b.nodes.iter().all(|n| !n.frame.vertical()) {
        return;
    }
    let frame = b.nodes[VIEW].frame;
    let ls = b.nodes[VIEW].layout.size;
    let r = Ref {
        frame,
        size: if frame.vertical() { swap(ls) } else { ls },
        shift: Point::ZERO,
    };
    walk(b, VIEW, r);
    if frame.vertical() {
        // Окно само — корень своего режима: размер и область прокрутки — физические.
        let v = &mut b.nodes[VIEW];
        v.layout.size = swap(ls);
        v.layout.scrollbar_size = swap(v.layout.scrollbar_size);
        let rtl = v.style.direction == taffy::Direction::Rtl;
        let border = Rect::ZERO;
        let content = from_start(v.layout.scrollable_overflow_rect, rtl, border, ls);
        v.layout.scrollable_overflow_rect =
            to_start(frame.edges_to_physical(content, ls), rtl, border, swap(ls));
        v.style = to_physical_style(&v.style, frame);
    }
}

/// Taffy отводит место под полосы в конце строки (в `rtl` — в начале) и в конце блоков, Blink —
/// справа и снизу ([`crate::Area::padding_box`]): в вертикальном письме содержимое с началом
/// справа или снизу сдвигается на их размер (`bars`, физический).
fn bar_shift(s: &Style, frame: Frame, bars: Size<f32>) -> Point<f32> {
    if !frame.vertical() {
        return Point::ZERO;
    }
    let o = crate::ScrollOrigin::of_writing(s, frame);
    Point {
        x: if o.right { -bars.width } else { 0.0 },
        y: if o.bottom { -bars.height } else { 0.0 },
    }
}

impl Node {
    /// Система, в которой хранятся стиль и раскладка бокса, — его контейнера.
    pub(crate) fn outer_frame(&self) -> Frame {
        self.boundary.as_ref().map_or(self.frame, |bd| bd.outer)
    }

    /// Раскладка бокса до [`to_physical`] в логических осях его содержимого.
    pub(crate) fn logical_area(&self) -> Area {
        let a = Area::physical(self);
        let outer = self.outer_frame();
        let own = self.frame;
        if outer == own {
            return a;
        }
        let side = |r: Rect<f32>| own.sides(outer.physical_sides(r));
        let size = own.size(outer.size(a.size));
        Area {
            size,
            border: side(a.border),
            padding: side(a.padding),
            bars: own.size(outer.size(a.bars)),
            content: own.edges_to_logical(outer.edges_to_physical(a.content, a.size), size),
        }
    }

    /// Полосы `bars` (физические) — в стили бокса в их системах.
    pub(crate) fn apply_bars(&mut self, bars: &crate::scrollbar::Bars) {
        let set = |s: &mut Style, frame: Frame| {
            bars.apply(s);
            if frame.vertical() {
                s.overflow = s.overflow.transpose();
                std::mem::swap(&mut s.scrollbar_width, &mut s.scrollbar_height);
            }
        };
        let outer = self.outer_frame();
        set(&mut self.style, outer);
        if let Some(bd) = &mut self.boundary {
            set(&mut bd.inner, self.frame);
        }
    }
}

fn walk<T: LayoutTree>(b: &mut BoxTree<'_, T>, n: usize, r: Ref) {
    let node = &b.nodes[n];
    let kids: Vec<usize> = node
        .children
        .iter()
        .copied()
        .filter(|&c| !b.is_out_of_flow(c))
        .chain(node.hoisted.iter().map(|&c| usize::from(c)))
        .collect();
    let outer = PhysicalSize {
        width: LayoutUnit::from_f32(r.size.width),
        height: LayoutUnit::from_f32(r.size.height),
    };
    for c in kids {
        let node = &mut b.nodes[c];
        // Строчные боксы и текст места не имеют: их фрагменты — от рамки корня строчного
        // контекста, в его системе.
        let line_level = matches!(
            node.kind,
            Kind::Text { .. }
                | Kind::Break { .. }
                | Kind::Element {
                    level: Level::Inline,
                    ..
                }
        );
        let vertical = r.frame.vertical();
        if vertical {
            for f in &mut node.fragments {
                *f = r.frame.rect(*f, outer);
                f.offset.left += LayoutUnit::from_f32(r.shift.x);
                f.offset.top += LayoutUnit::from_f32(r.shift.y);
            }
        }
        let mut shift = Point::ZERO;
        if !line_level && (vertical || node.frame.vertical()) {
            let rtl = node.style.direction == taffy::Direction::Rtl;
            let l = &mut node.layout;
            let size = l.size;
            let content = from_start(l.scrollable_overflow_rect, rtl, l.border, size);
            if vertical {
                let place = |p: Point<f32>| {
                    let p = r.frame.place(p.x, p.y, size.width, size.height, r.size);
                    Point {
                        x: p.x + r.shift.x,
                        y: p.y + r.shift.y,
                    }
                };
                l.location = place(l.location);
                node.flow_location = place(node.flow_location);
                l.size = swap(l.size);
                l.scrollbar_size = swap(l.scrollbar_size);
                l.margin = r.frame.physical_sides(l.margin);
                l.padding = r.frame.physical_sides(l.padding);
                l.border = r.frame.physical_sides(l.border);
            }
            shift = bar_shift(&node.style, node.frame, l.scrollbar_size);
            let content = move_edges(r.frame.edges_to_physical(content, size), shift);
            l.scrollable_overflow_rect = to_start(content, rtl, l.border, l.size);
        }
        let style_frame = node.outer_frame();
        if style_frame.vertical() {
            node.style = to_physical_style(&node.style, style_frame);
        }
        let inner = if line_level {
            r
        } else {
            Ref {
                frame: node.frame,
                size: node.layout.size,
                shift,
            }
        };
        walk(b, c, inner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use taffy::{LengthPercentage, LengthPercentageAuto};

    fn lp(v: f32) -> LengthPercentage {
        LengthPercentage::length(v)
    }

    fn style() -> Style {
        Style {
            size: Size {
                width: Dimension::length(100.0),
                height: Dimension::percent(0.5),
            },
            min_size: Size {
                width: LengthPercentageAuto::length(1.0),
                height: LengthPercentageAuto::auto(),
            },
            margin: Rect {
                left: LengthPercentageAuto::length(1.0),
                right: LengthPercentageAuto::length(2.0),
                top: LengthPercentageAuto::length(3.0),
                bottom: LengthPercentageAuto::auto(),
            },
            padding: Rect {
                left: lp(1.0),
                right: lp(2.0),
                top: lp(3.0),
                bottom: lp(4.0),
            },
            overflow: Point {
                x: taffy::Overflow::Hidden,
                y: taffy::Overflow::Visible,
            },
            aspect_ratio: Some(2.0),
            ..Style::DEFAULT
        }
    }

    /// CSS Writing Modes 4 §6.4 (таблица сопоставления сторон): `vertical-rl` — начало блока
    /// справа, `vertical-lr` — слева, `sideways-lr` — начало строки снизу.
    #[test]
    fn sides_follow_abstract_box_mapping() {
        let s = style();
        let rl = to_logical(&s, Frame::Rl);
        assert_eq!(rl.size.width, Dimension::percent(0.5));
        assert_eq!(rl.size.height, Dimension::length(100.0));
        assert_eq!(rl.min_size.height, LengthPercentageAuto::length(1.0));
        assert_eq!(rl.padding.left, lp(3.0));
        assert_eq!(rl.padding.right, lp(4.0));
        assert_eq!(rl.padding.top, lp(2.0));
        assert_eq!(rl.padding.bottom, lp(1.0));
        assert_eq!(rl.overflow.y, taffy::Overflow::Hidden);
        assert_eq!(rl.aspect_ratio, Some(0.5));
        let lr = to_logical(&s, Frame::Lr);
        assert_eq!(lr.padding.top, lp(1.0));
        assert_eq!(lr.padding.bottom, lp(2.0));
        assert_eq!(lr.margin.right, LengthPercentageAuto::auto());
        let slr = to_logical(&s, Frame::SidewaysLr);
        assert_eq!(slr.padding.left, lp(4.0));
        assert_eq!(slr.padding.right, lp(3.0));
        assert_eq!(slr.padding.top, lp(1.0));
    }

    #[test]
    fn logical_round_trips_to_physical() {
        let s = style();
        for f in [Frame::Horizontal, Frame::Rl, Frame::Lr, Frame::SidewaysLr] {
            let back = to_physical_style(&to_logical(&s, f), f);
            assert_eq!(back.size, s.size);
            assert_eq!(back.min_size, s.min_size);
            assert_eq!(back.margin, s.margin);
            assert_eq!(back.padding, s.padding);
            assert_eq!(back.overflow, s.overflow);
            assert_eq!(back.aspect_ratio, s.aspect_ratio);
        }
    }

    /// `WritingModeConverter::SlowToPhysical`: прямоугольник 10×20 (строка × блок) на (5, 7)
    /// в контейнере 100×200.
    #[test]
    fn place_converts_like_writing_mode_converter() {
        let outer = Size {
            width: 100.0,
            height: 200.0,
        };
        let p = |f: Frame| f.place(5.0, 7.0, 10.0, 20.0, outer);
        assert_eq!(p(Frame::Horizontal), Point { x: 5.0, y: 7.0 });
        assert_eq!(p(Frame::Rl), Point { x: 73.0, y: 5.0 });
        assert_eq!(p(Frame::Lr), Point { x: 7.0, y: 5.0 });
        assert_eq!(p(Frame::SidewaysLr), Point { x: 7.0, y: 185.0 });
    }

    #[test]
    fn fallback_is_icb_capped_by_fixed_parent_height() {
        let vp = Viewport {
            width: LayoutUnit::from_int(800),
            height: LayoutUnit::from_int(600),
        };
        assert_eq!(fallback(&Style::DEFAULT, Frame::Horizontal, vp), 600.0);
        assert_eq!(fallback(&Style::DEFAULT, Frame::Rl, vp), 800.0);
        let fixed = Style {
            size: Size {
                width: Dimension::auto(),
                height: Dimension::length(300.0),
            },
            box_sizing: BoxSizing::BorderBox,
            padding: Rect {
                left: lp(0.0),
                right: lp(0.0),
                top: lp(10.0),
                bottom: lp(5.0),
            },
            ..Style::DEFAULT
        };
        assert_eq!(fallback(&fixed, Frame::Horizontal, vp), 285.0);
    }
}
